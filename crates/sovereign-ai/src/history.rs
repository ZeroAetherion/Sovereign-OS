// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! Chat history: what was asked and answered, for this boot (the state
//! directory is on the RAM root). Redacted before it is written.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::secret::Redactor;

/// Longest text kept per entry.
const MAX_TEXT: usize = 16 << 10;

/// One entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds.
    pub time: u64,
    /// `user`, `assistant`, `tool` or `result`.
    pub role: String,
    /// What was said (redacted, cut to 16 KiB).
    pub text: String,
}

/// The history file.
#[derive(Debug)]
pub struct History {
    path: PathBuf,
    file: File,
    redactor: Redactor,
}

impl History {
    /// Open (or create) the history at `path`.
    pub fn open(path: &Path, redactor: Redactor) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { path: path.to_path_buf(), file, redactor })
    }

    /// Append an entry.
    pub fn record(&mut self, role: &str, text: &str) -> io::Result<()> {
        let mut text = self.redactor.redact(text);
        if text.len() > MAX_TEXT {
            let mut cut = MAX_TEXT;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str(" [...]");
        }
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut line = serde_json::to_string(&Entry { time, role: role.into(), text }).map_err(io::Error::other)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.flush()
    }

    /// Every entry so far.
    pub fn load(&self) -> io::Result<Vec<Entry>> {
        let f = File::open(&self.path)?;
        Ok(BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect())
    }
}
