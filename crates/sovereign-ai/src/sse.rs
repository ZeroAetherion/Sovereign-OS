// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Server-sent events (`text/event-stream`), parsed incrementally.

use std::io::{self, Read};

/// One event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Event {
    /// The `event:` field (empty: the default `message`).
    pub event: String,
    /// The `data:` lines, joined with `\n`.
    pub data: String,
}

/// Longest line accepted.
const MAX_LINE: usize = 4 << 20;

/// Events from a byte stream.
#[derive(Debug)]
pub struct Reader<R> {
    r: R,
    buf: Vec<u8>,
    pending: Event,
    has_data: bool,
    eof: bool,
}

impl<R: Read> Reader<R> {
    /// Read events from `r`.
    pub fn new(r: R) -> Self {
        Self { r, buf: Vec::new(), pending: Event::default(), has_data: false, eof: false }
    }

    fn line(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let mut l: Vec<u8> = self.buf.drain(..=i).collect();
                l.pop();
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&l).into_owned()));
            }
            if self.eof {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let l = std::mem::take(&mut self.buf);
                return Ok(Some(String::from_utf8_lossy(&l).into_owned()));
            }
            if self.buf.len() > MAX_LINE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "event stream line too long"));
            }
            let mut chunk = [0u8; 8192];
            let n = self.r.read(&mut chunk)?;
            if n == 0 {
                self.eof = true;
            } else {
                self.buf.extend_from_slice(&chunk[..n]);
            }
        }
    }

    /// The next event, or `None` at the end of the stream.
    pub fn next_event(&mut self) -> io::Result<Option<Event>> {
        loop {
            let Some(line) = self.line()? else {
                // A last event without its blank line still counts.
                if self.has_data {
                    self.has_data = false;
                    return Ok(Some(std::mem::take(&mut self.pending)));
                }
                return Ok(None);
            };
            if line.is_empty() {
                if self.has_data {
                    self.has_data = false;
                    return Ok(Some(std::mem::take(&mut self.pending)));
                }
                self.pending = Event::default();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line.as_str(), ""),
            };
            match field {
                "event" => self.pending.event = value.to_string(),
                "data" => {
                    if self.has_data {
                        self.pending.data.push('\n');
                    }
                    self.pending.data.push_str(value);
                    self.has_data = true;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds one byte per read: events must not depend on read sizes.
    struct Trickle(Vec<u8>, usize);

    impl Read for Trickle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.1 >= self.0.len() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[self.1];
            self.1 += 1;
            Ok(1)
        }
    }

    #[test]
    fn events() {
        let text = ": comment\r\nevent: message_start\r\ndata: {\"a\":1}\r\n\r\ndata: one\ndata: two\n\nevent: ping\n\ndata: [DONE]";
        let mut r = Reader::new(Trickle(text.as_bytes().to_vec(), 0));
        let mut got = Vec::new();
        while let Some(e) = r.next_event().expect("event") {
            got.push(e);
        }
        assert_eq!(
            got,
            [
                Event { event: "message_start".into(), data: "{\"a\":1}".into() },
                Event { event: String::new(), data: "one\ntwo".into() },
                Event { event: String::new(), data: "[DONE]".into() },
            ]
        );
    }
}
