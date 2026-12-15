// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! API keys and redaction.
//!
//! A [`Secret`] prints as `[redacted]` (`Debug` and `Display`) and only
//! [`Secret::expose`] gives the value, which this crate calls in one place:
//! building a request's authentication header. Everything that leaves the
//! engine as text (log lines, error messages, audit entries, history,
//! tool results sent to a model) goes through a [`Redactor`] that knows
//! every configured secret and replaces it wherever it appears.

use std::fmt;
use std::sync::{Arc, RwLock};

/// What a redacted secret reads as.
pub const REDACTED: &str = "[redacted]";

/// A secret string (an API key).
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap `value` (surrounding whitespace dropped).
    pub fn new(value: &str) -> Self {
        Self(value.trim().to_string())
    }

    /// The value: only for an authentication header.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether it is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// Replaces every known secret in text. Cheap to clone (shared).
#[derive(Clone, Default)]
pub struct Redactor {
    secrets: Arc<RwLock<Vec<String>>>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.secrets.read().map(|s| s.len()).unwrap_or(0);
        write!(f, "Redactor({n} secrets)")
    }
}

/// Secrets shorter than this are not redacted (they would match ordinary
/// text); no provider issues keys this short.
const MIN_SECRET: usize = 8;

impl Redactor {
    /// An empty redactor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Learn `secret`.
    pub fn add(&self, secret: &Secret) {
        if secret.0.len() < MIN_SECRET {
            return;
        }
        if let Ok(mut s) = self.secrets.write()
            && !s.contains(&secret.0)
        {
            s.push(secret.0.clone());
            // Longest first: a key that contains another is replaced whole.
            s.sort_by_key(|k| std::cmp::Reverse(k.len()));
        }
    }

    /// `text` with every known secret replaced by [`REDACTED`].
    pub fn redact(&self, text: &str) -> String {
        let Ok(secrets) = self.secrets.read() else { return REDACTED.into() };
        let mut out = text.to_string();
        for s in secrets.iter() {
            if out.contains(s.as_str()) {
                out = out.replace(s.as_str(), REDACTED);
            }
        }
        out
    }

    /// Whether `text` contains a known secret.
    pub fn leaks(&self, text: &str) -> bool {
        self.secrets.read().map(|s| s.iter().any(|k| text.contains(k.as_str()))).unwrap_or(true)
    }
}

impl Redactor {
    /// Byte length of the longest suffix of `text` that could be the
    /// start of a known secret (a proper prefix of one).
    fn partial_suffix(&self, text: &str) -> usize {
        let Ok(secrets) = self.secrets.read() else { return 0 };
        let mut best = 0;
        for k in secrets.iter() {
            for n in (best + 1..k.len().min(text.len() + 1)).rev() {
                if k.is_char_boundary(n) && text.is_char_boundary(text.len() - n) && text.ends_with(&k[..n]) {
                    best = n;
                    break;
                }
            }
        }
        best
    }

    /// A redactor for text that arrives in pieces.
    pub fn stream(&self) -> StreamRedactor {
        StreamRedactor { redactor: self.clone(), held: String::new() }
    }
}

/// Redacts streamed text: a secret split across pieces is still caught,
/// because a tail that could be the start of one is held back until the
/// next piece shows what it is.
#[derive(Debug)]
pub struct StreamRedactor {
    redactor: Redactor,
    held: String,
}

impl StreamRedactor {
    /// The next piece; what can be shown of the stream so far.
    pub fn push(&mut self, piece: &str) -> String {
        self.held.push_str(piece);
        let text = self.redactor.redact(&self.held);
        let cut = text.len() - self.redactor.partial_suffix(&text);
        self.held = text[cut..].to_string();
        text[..cut].to_string()
    }

    /// The end of the stream: whatever was held back.
    pub fn finish(&mut self) -> String {
        self.redactor.redact(&std::mem::take(&mut self.held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_print() {
        let k = Secret::new("  sk-ant-api03-ABCDEFGH  ");
        assert_eq!(format!("{k} {k:?}"), "[redacted] [redacted]");
        assert_eq!(k.expose(), "sk-ant-api03-ABCDEFGH");
        let r = Redactor::new();
        r.add(&k);
        r.add(&Secret::new("short"));
        let text = "header x-api-key: sk-ant-api03-ABCDEFGH, again sk-ant-api03-ABCDEFGH; short stays";
        assert_eq!(r.redact(text), "header x-api-key: [redacted], again [redacted]; short stays");
        assert!(r.leaks(text));
        assert!(!r.leaks(&r.redact(text)));
    }

    #[test]
    fn streamed_secrets_are_caught() {
        let r = Redactor::new();
        r.add(&Secret::new("sk-ant-SECRET-123456"));
        let text = "key sk-ant-SECRET-123456 and sk-ant-SEC (not a key) é sk-ant-SECRET-123456";
        for size in 1..=9 {
            let mut s = r.stream();
            let chars: Vec<char> = text.chars().collect();
            let mut out = String::new();
            for piece in chars.chunks(size) {
                let shown = s.push(&piece.iter().collect::<String>());
                assert!(!r.leaks(&shown));
                out.push_str(&shown);
            }
            out.push_str(&s.finish());
            assert_eq!(out, "key [redacted] and sk-ant-SEC (not a key) é [redacted]", "pieces of {size}");
        }
    }
}
