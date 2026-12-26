//! Server-Sent Events (SSE) support for live sync.
//!
//! `rVaultSync` v0.2.0+ exposes `GET /v1/vaults/{vault_id}/events`, a
//! `text/event-stream` that carries *only* sequence numbers — never record data
//! — so the zero-knowledge property is unchanged. A client treats each event as
//! "something new may be on the server" and runs its normal pull/merge/push.
//!
//! This module holds the transport-independent pieces: an incremental frame
//! parser that copes with arbitrary chunk boundaries, and the typed events.

use serde::Deserialize;

/// Longest single line we will buffer; anything longer is dropped as malformed
/// (the real events are a few dozen bytes).
const MAX_LINE_BYTES: usize = 16 * 1024;
/// Largest `data` payload we will accumulate for one frame.
const MAX_DATA_BYTES: usize = 64 * 1024;

/// One dispatched SSE frame (`event:` name plus the joined `data:` lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    /// Event name; `"message"` when the frame had no `event:` line.
    pub event: String,
    pub data: String,
}

/// Incremental SSE parser. Feed it raw bytes as they arrive; it returns every
/// frame completed by that chunk. Comments (`: keepalive`), unknown fields,
/// `id:` / `retry:` lines and malformed input are ignored.
#[derive(Debug, Default)]
pub struct SseParser {
    line: Vec<u8>,
    line_overflow: bool,
    /// The previous byte was `\r`, so a following `\n` is part of the same break.
    after_cr: bool,
    event: Option<String>,
    data: String,
    has_data: bool,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed more bytes; returns the frames that completed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<SseFrame> {
        let mut out = Vec::new();
        for &b in bytes {
            match b {
                b'\n' if self.after_cr => {
                    // second half of a CRLF; the line already ended at the CR
                    self.after_cr = false;
                }
                b'\r' | b'\n' => {
                    self.after_cr = b == b'\r';
                    if let Some(f) = self.end_line() {
                        out.push(f);
                    }
                }
                _ => {
                    self.after_cr = false;
                    if self.line.len() < MAX_LINE_BYTES {
                        self.line.push(b);
                    } else {
                        self.line_overflow = true;
                    }
                }
            }
        }
        out
    }

    fn end_line(&mut self) -> Option<SseFrame> {
        let overflow = std::mem::take(&mut self.line_overflow);
        let raw = std::mem::take(&mut self.line);
        if overflow {
            return None; // drop an absurdly long line, keep the stream alive
        }
        if raw.is_empty() {
            return self.dispatch();
        }
        let line = String::from_utf8_lossy(&raw);
        if line.starts_with(':') {
            return None; // comment / keepalive
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_ref(), ""),
        };
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" if self.data.len() + value.len() < MAX_DATA_BYTES => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            _ => {} // id, retry, unknown
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseFrame> {
        let event = self.event.take();
        let has_data = std::mem::take(&mut self.has_data);
        let data = std::mem::take(&mut self.data);
        if !has_data {
            return None; // blank line with nothing pending
        }
        Some(SseFrame {
            event: event
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| "message".into()),
            data,
        })
    }
}

/// A live-sync event from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncEvent {
    /// Sent once right after connecting: the server's current highest `seq`.
    Ready { seq: i64 },
    /// Another device pushed `count` envelopes; the server's highest `seq` is now `seq`.
    Update { seq: i64, count: i64 },
    /// This connection's sync token was revoked (shared vaults).
    TokenRevoked,
    /// The owner wiped the shared vault for every client.
    VaultWiped,
}

impl SyncEvent {
    /// Sequence number carried by ready / update; None for control events.
    pub fn seq(&self) -> Option<i64> {
        match *self {
            SyncEvent::Ready { seq } | SyncEvent::Update { seq, .. } => Some(seq),
            SyncEvent::TokenRevoked | SyncEvent::VaultWiped => None,
        }
    }

    /// Interpret a frame; `None` for unknown event names or malformed payloads.
    pub fn from_frame(frame: &SseFrame) -> Option<Self> {
        #[derive(Deserialize)]
        struct Payload {
            seq: i64,
            #[serde(default)]
            count: i64,
        }
        let kind = frame.event.as_str();
        // Control events: the payload names the vault, but the stream is
        // already authenticated for exactly one vault, so it is not checked.
        match kind {
            "token_revoked" => return Some(SyncEvent::TokenRevoked),
            "vault_wiped" => return Some(SyncEvent::VaultWiped),
            _ => {}
        }
        if kind != "ready" && kind != "update" {
            return None;
        }
        let p: Payload = serde_json::from_str(frame.data.trim()).ok()?;
        if p.seq < 0 {
            return None;
        }
        Some(if kind == "ready" {
            SyncEvent::Ready { seq: p.seq }
        } else {
            SyncEvent::Update {
                seq: p.seq,
                count: p.count.max(0),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(chunks: &[&[u8]]) -> Vec<SseFrame> {
        let mut p = SseParser::new();
        chunks.iter().flat_map(|c| p.feed(c)).collect()
    }

    fn events(chunks: &[&[u8]]) -> Vec<SyncEvent> {
        parse_all(chunks)
            .iter()
            .filter_map(SyncEvent::from_frame)
            .collect()
    }

    #[test]
    fn parses_ready_and_update() {
        let ev = events(&[
            b"event: ready\ndata: {\"seq\":1103}\n\n",
            b"event: update\ndata: {\"seq\":1104,\"count\":1}\n\n",
        ]);
        assert_eq!(
            ev,
            vec![
                SyncEvent::Ready { seq: 1103 },
                SyncEvent::Update {
                    seq: 1104,
                    count: 1
                }
            ]
        );
        assert_eq!(ev[1].seq(), Some(1104));
    }

    #[test]
    fn keepalive_comments_are_ignored() {
        let frames = parse_all(&[b": keepalive\n\n: keepalive\n\n"]);
        assert!(frames.is_empty());
        let ev = events(&[
            b": keepalive\n\nevent: update\ndata: {\"seq\":5,\"count\":2}\n\n: keepalive\n\n",
        ]);
        assert_eq!(ev, vec![SyncEvent::Update { seq: 5, count: 2 }]);
    }

    #[test]
    fn handles_chunks_split_anywhere() {
        let whole = b": keepalive\n\nevent: ready\ndata: {\"seq\":42}\n\nevent: update\ndata: {\"seq\":43,\"count\":1}\n\n";
        // split at every possible single byte boundary
        for cut in 0..=whole.len() {
            let ev = events(&[&whole[..cut], &whole[cut..]]);
            assert_eq!(
                ev,
                vec![
                    SyncEvent::Ready { seq: 42 },
                    SyncEvent::Update { seq: 43, count: 1 }
                ],
                "cut at {cut}"
            );
        }
        // and one byte at a time
        let singles: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(events(&singles).len(), 2);
    }

    #[test]
    fn handles_crlf_and_cr_even_when_split() {
        let ev = events(&[b"event: ready\r\ndata: {\"seq\":7}\r\n\r\n"]);
        assert_eq!(ev, vec![SyncEvent::Ready { seq: 7 }]);
        // CR | LF split across chunks must not produce a phantom blank line
        let frames = parse_all(&[b"event: ready\r", b"\ndata: {\"seq\":7}\r", b"\n\r", b"\n"]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event, "ready");
        // bare CR line endings
        assert_eq!(events(&[b"event: ready\rdata: {\"seq\":8}\r\r"]).len(), 1);
    }

    #[test]
    fn frame_without_event_name_is_message_and_not_a_sync_event() {
        let frames = parse_all(&[b"data: {\"seq\":9}\n\n"]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event, "message");
        assert_eq!(SyncEvent::from_frame(&frames[0]), None);
    }

    #[test]
    fn multi_line_data_is_joined_and_space_after_colon_is_optional() {
        let frames = parse_all(&[b"event:x\ndata:a\ndata: b\ndata\n\n"]);
        assert_eq!(frames[0].event, "x");
        assert_eq!(frames[0].data, "a\nb\n");
        let ev = events(&[b"event:ready\ndata:{\"seq\":3}\n\n"]);
        assert_eq!(ev, vec![SyncEvent::Ready { seq: 3 }]);
    }

    #[test]
    fn malformed_input_never_panics_or_poisons_the_stream() {
        let ev = events(&[
            b"event: ready\ndata: not json\n\n",
            b"event: update\ndata: {\"seq\":-4}\n\n",
            b"event: update\ndata: {\"nope\":1}\n\n",
            b"event: bogus\ndata: {\"seq\":1}\n\n",
            b"\n\n\n",
            b"garbage line with no colon\n\n",
            b"\xff\xfe\xfd: \xff\n\n",
            b"event: update\ndata: {\"seq\":10,\"count\":3}\n\n",
        ]);
        assert_eq!(ev, vec![SyncEvent::Update { seq: 10, count: 3 }]);
    }

    #[test]
    fn id_and_retry_fields_are_ignored() {
        let ev = events(&[b"id: 5\nretry: 1000\nevent: ready\ndata: {\"seq\":5}\n\n"]);
        assert_eq!(ev, vec![SyncEvent::Ready { seq: 5 }]);
    }

    #[test]
    fn overlong_line_is_dropped() {
        let mut big = b"data: ".to_vec();
        big.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES + 100));
        big.extend_from_slice(b"\n\nevent: ready\ndata: {\"seq\":1}\n\n");
        let ev = events(&[&big]);
        assert_eq!(ev, vec![SyncEvent::Ready { seq: 1 }]);
    }

    #[test]
    fn update_without_count_defaults_to_zero() {
        let ev = events(&[b"event: update\ndata: {\"seq\":2}\n\n"]);
        assert_eq!(ev, vec![SyncEvent::Update { seq: 2, count: 0 }]);
    }
}
