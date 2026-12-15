// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The audit log: every request, tool call, approval, snapshot and
//! rollback, hash-chained. It is the Ophanim's record ([`CHOIR`], rank 3 of
//! the Nine-Choir Kingdom, the Thrones that keep the record); a standalone
//! `ophanim-audit` is planned.
//!
//! One JSON object per line: `seq`, `time` (Unix seconds), `kind`,
//! `detail`, `prev` and `hash`, where `hash` = SHA-256 of `prev`, `seq`,
//! `time`, `kind` and `detail` (newline-separated) and `prev` is the
//! previous entry's hash (64 zeros for the first). Editing, removing or
//! reordering any line breaks every hash after it ([`verify`]). Details
//! pass through the [`Redactor`] first: no secret is ever written.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sovereign_choir::Choir;

use crate::secret::Redactor;

/// The Choir the audit trail belongs to: the Ophanim (Thrones).
pub const CHOIR: Choir = Choir::Ophanim;

/// The first entry's `prev`.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// One entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Position, from 1.
    pub seq: u64,
    /// Unix seconds.
    pub time: u64,
    /// What happened (`ask`, `provider`, `tool`, `approval`, ...).
    pub kind: String,
    /// Detail (redacted).
    pub detail: String,
    /// The previous entry's hash.
    pub prev: String,
    /// This entry's hash.
    pub hash: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The hash of an entry's fields.
pub fn hash(prev: &str, seq: u64, time: u64, kind: &str, detail: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update(b"\n");
    h.update(seq.to_string().as_bytes());
    h.update(b"\n");
    h.update(time.to_string().as_bytes());
    h.update(b"\n");
    h.update(kind.as_bytes());
    h.update(b"\n");
    h.update(detail.as_bytes());
    hex(&h.finalize())
}

/// The log, appended to a file.
#[derive(Debug)]
pub struct Audit {
    path: PathBuf,
    file: File,
    redactor: Redactor,
    seq: u64,
    last: String,
}

impl Audit {
    /// Open (or create) the log at `path`, continuing its chain. Fails if
    /// the existing chain does not verify.
    pub fn open(path: &Path, redactor: Redactor) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let (seq, last) = if path.exists() {
            let entries = verify(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            entries.last().map_or((0, GENESIS.to_string()), |e| (e.seq, e.hash.clone()))
        } else {
            (0, GENESIS.to_string())
        };
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { path: path.to_path_buf(), file, redactor, seq, last })
    }

    /// Where it is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append an entry; returns its hash.
    pub fn record(&mut self, kind: &str, detail: &str) -> io::Result<String> {
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let detail = self.redactor.redact(detail);
        let seq = self.seq + 1;
        let h = hash(&self.last, seq, time, kind, &detail);
        let e = Entry { seq, time, kind: kind.into(), detail, prev: self.last.clone(), hash: h.clone() };
        let mut line = serde_json::to_string(&e).map_err(io::Error::other)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        self.seq = seq;
        self.last = h.clone();
        Ok(h)
    }
}

/// Check the whole chain at `path`; its entries if it holds.
pub fn verify(path: &Path) -> Result<Vec<Entry>, String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut prev = GENESIS.to_string();
    let mut out = Vec::new();
    for (n, line) in BufReader::new(f).lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", n + 1))?;
        let e: Entry = serde_json::from_str(&line).map_err(|_| format!("line {}: not an audit entry", n + 1))?;
        if e.seq != n as u64 + 1 {
            return Err(format!("line {}: sequence {} out of order", n + 1, e.seq));
        }
        if e.prev != prev {
            return Err(format!("entry {}: does not follow the entry before it", e.seq));
        }
        if hash(&e.prev, e.seq, e.time, &e.kind, &e.detail) != e.hash {
            return Err(format!("entry {}: hash mismatch (edited)", e.seq));
        }
        prev = e.hash.clone();
        out.push(e);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::Secret;

    #[test]
    fn chain_detects_edits_and_keeps_secrets_out() {
        let dir = std::env::temp_dir().join(format!("sovereign-ai-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("audit.jsonl");
        let r = Redactor::new();
        r.add(&Secret::new("sk-secret-value-123"));
        let mut a = Audit::open(&path, r.clone()).expect("open");
        a.record("ask", "what CPU is this?").expect("record");
        a.record("provider", "claude rejected key sk-secret-value-123").expect("record");
        drop(a);
        let mut a = Audit::open(&path, r).expect("reopen continues the chain");
        a.record("tool", "system_info (tier 1)").expect("record");
        let entries = verify(&path).expect("verifies");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].detail, "claude rejected key [redacted]");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("sk-secret-value-123"));

        let tampered = text.replacen("what CPU", "what GPU", 1);
        std::fs::write(&path, tampered).expect("write");
        assert!(verify(&path).expect_err("edited").contains("entry 1: hash mismatch"));
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(&path, format!("{}\n{}\n", lines[0], lines[2])).expect("write");
        assert!(verify(&path).is_err(), "a removed entry breaks the chain");
        assert!(Audit::open(&path, Redactor::new()).is_err(), "a broken log is not continued");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
