// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: GPL-2.0-only
//! A minimal QMP client: types text on the guest's USB keyboard
//! (`send-key`), the way a person would, moves and clicks the USB mouse
//! (`input-send-event`) and takes screenshots (`screendump`). Aetherion reads
//! no serial input, so this is how the smoke test and the headless console
//! reach the guest.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::Result;

/// Key hold time and gap between keys. USB HID boot keyboards are polled;
/// these leave every press and release a few polls.
const HOLD_MS: u32 = 40;
const GAP: Duration = Duration::from_millis(45);

/// A connected QMP session.
pub struct Qmp {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Qmp {
    /// Connect (retrying while QEMU creates the socket) and negotiate.
    pub fn connect(socket: &Path, timeout: Duration) -> Result<Self> {
        let deadline = Instant::now() + timeout;
        let stream = loop {
            match UnixStream::connect(socket) {
                Ok(s) => break s,
                Err(e) if Instant::now() > deadline => return Err(format!("qmp connect {}: {e}", socket.display())),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(20))).map_err(|e| e.to_string())?;
        let reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        let mut q = Self { stream, reader };
        let mut greeting = String::new();
        q.reader.read_line(&mut greeting).map_err(|e| format!("qmp greeting: {e}"))?;
        if !greeting.contains("QMP") {
            return Err(format!("qmp: unexpected greeting {greeting:?}"));
        }
        q.command(r#"{"execute":"qmp_capabilities"}"#)?;
        Ok(q)
    }

    /// Send one command; skip events until its answer.
    pub fn command(&mut self, json: &str) -> Result<String> {
        self.stream
            .write_all(json.as_bytes())
            .and_then(|()| self.stream.write_all(b"\n"))
            .map_err(|e| format!("qmp write: {e}"))?;
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line).map_err(|e| format!("qmp read: {e}"))? == 0 {
                return Err("qmp: connection closed".into());
            }
            if line.contains("\"return\"") {
                return Ok(line);
            }
            if line.contains("\"error\"") {
                return Err(format!("qmp: {}", line.trim()));
            }
        }
    }

    /// Press `keys` (QEMU qcodes) together, then release them.
    pub fn chord(&mut self, keys: &[&str]) -> Result {
        let list: Vec<String> = keys.iter().map(|k| format!(r#"{{"type":"qcode","data":"{k}"}}"#)).collect();
        self.command(&format!(
            r#"{{"execute":"send-key","arguments":{{"keys":[{}],"hold-time":{HOLD_MS}}}}}"#,
            list.join(",")
        ))?;
        std::thread::sleep(GAP);
        Ok(())
    }

    /// Type `text` (US layout); `\n` is Enter.
    pub fn type_text(&mut self, text: &str) -> Result {
        for c in text.chars() {
            let keys = keys_for(c).ok_or_else(|| format!("cannot type {c:?} on a US keyboard"))?;
            self.chord(&keys)?;
        }
        Ok(())
    }

    /// Move the USB mouse by (`dx`, `dy`).
    pub fn mouse_move(&mut self, dx: i32, dy: i32) -> Result {
        self.command(&format!(
            r#"{{"execute":"input-send-event","arguments":{{"events":[{{"type":"rel","data":{{"axis":"x","value":{dx}}}}},{{"type":"rel","data":{{"axis":"y","value":{dy}}}}}]}}}}"#
        ))?;
        std::thread::sleep(GAP);
        Ok(())
    }

    /// Press (`down`) or release mouse `button` (`left`, `right`,
    /// `middle`, `wheel-up`, `wheel-down`).
    pub fn mouse_button(&mut self, button: &str, down: bool) -> Result {
        self.command(&format!(
            r#"{{"execute":"input-send-event","arguments":{{"events":[{{"type":"btn","data":{{"down":{down},"button":"{button}"}}}}]}}}}"#
        ))?;
        std::thread::sleep(Duration::from_millis(u64::from(HOLD_MS)));
        Ok(())
    }

    /// Press and release mouse `button`.
    pub fn mouse_click(&mut self, button: &str) -> Result {
        self.mouse_button(button, true)?;
        self.mouse_button(button, false)?;
        std::thread::sleep(GAP);
        Ok(())
    }

    /// Save the primary display as a binary PPM at `path` (absolute).
    pub fn screendump(&mut self, path: &Path) -> Result {
        let _ = std::fs::remove_file(path);
        let p = path.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
        self.command(&format!(r#"{{"execute":"screendump","arguments":{{"filename":"{p}"}}}}"#))?;
        Ok(())
    }

    /// Ctrl+`letter` (`'c'`, `'d'`, `'u'`, ...).
    pub fn ctrl(&mut self, letter: char) -> Result {
        let key = keys_for(letter.to_ascii_lowercase())
            .filter(|k| k.len() == 1 && letter.is_ascii_alphabetic())
            .ok_or_else(|| format!("no Ctrl+{letter:?}"))?;
        self.chord(&["ctrl", key[0]])
    }
}

/// The qcodes that type `c` on a US layout.
pub fn keys_for(c: char) -> Option<Vec<&'static str>> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v",
        "w", "x", "y", "z",
    ];
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";
    let plain = |k: &'static str| Some(vec![k]);
    let shift = |k: &'static str| Some(vec!["shift", k]);
    match c {
        'a'..='z' => plain(LETTERS[(c as u8 - b'a') as usize]),
        'A'..='Z' => shift(LETTERS[(c as u8 - b'A') as usize]),
        '0'..='9' => plain(DIGITS[(c as u8 - b'0') as usize]),
        _ if SHIFTED_DIGITS.contains(c) => shift(DIGITS[SHIFTED_DIGITS.find(c)?]),
        ' ' => plain("spc"),
        '\n' => plain("ret"),
        '\t' => plain("tab"),
        '-' => plain("minus"),
        '_' => shift("minus"),
        '=' => plain("equal"),
        '+' => shift("equal"),
        '[' => plain("bracket_left"),
        '{' => shift("bracket_left"),
        ']' => plain("bracket_right"),
        '}' => shift("bracket_right"),
        '\\' => plain("backslash"),
        '|' => shift("backslash"),
        ';' => plain("semicolon"),
        ':' => shift("semicolon"),
        '\'' => plain("apostrophe"),
        '"' => shift("apostrophe"),
        '`' => plain("grave_accent"),
        '~' => shift("grave_accent"),
        ',' => plain("comma"),
        '<' => shift("comma"),
        '.' => plain("dot"),
        '>' => shift("dot"),
        '/' => plain("slash"),
        '?' => shift("slash"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_layout() {
        assert_eq!(keys_for('a'), Some(vec!["a"]));
        assert_eq!(keys_for('Z'), Some(vec!["shift", "z"]));
        assert_eq!(keys_for('$'), Some(vec!["shift", "4"]));
        assert_eq!(keys_for('('), Some(vec!["shift", "9"]));
        assert_eq!(keys_for(')'), Some(vec!["shift", "0"]));
        assert_eq!(keys_for('|'), Some(vec!["shift", "backslash"]));
        assert_eq!(keys_for('\n'), Some(vec!["ret"]));
        assert_eq!(keys_for('é'), None);
        for c in (' '..='~').chain(['\n', '\t']) {
            assert!(keys_for(c).is_some(), "{c:?}");
        }
    }
}
