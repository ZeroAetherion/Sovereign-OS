// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The interactive line editor: cursor movement, editing, history and
//! reverse search over a byte stream, drawn on one row.
//!
//! The shell puts the terminal in raw mode ([`sovereign_sdk::tty::Raw`])
//! while a line is read, and back to cooked mode before it runs the line.
//! [`Editor::read_line`] takes any `Read`/`Write` pair, so it is tested
//! on byte streams.
//!
//! Keys (Emacs and xterm style, as bash's defaults):
//! - Left/Right, `^B`/`^F`; Home/End, `^A`/`^E`; Ctrl+Left/Right and
//!   Alt+B/F by word;
//! - Backspace, Delete, `^D` (on an empty line: end of input), `^W` and
//!   Alt+Backspace (word before), Alt+D (word after), `^U`/`^K` (to the
//!   start/end);
//! - Up/Down, `^P`/`^N`: history ([`HISTORY_MAX`] lines, this session
//!   only); `^R`: reverse search;
//! - `^L` clears the screen; `^C` abandons the line; Enter runs it.
//!
//! **Drawing.** A line wider than the terminal scrolls sideways, so the
//! editor only ever draws on its own row. [`Draw::Ansi`] (terminal
//! emulators) erases with `CSI K` and moves with `CSI n C`;
//! [`Draw::Plain`] (Aetherion's framebuffer console, which draws only
//! text, `\r`, backspace and SGR colours) rewrites the row with spaces and
//! `\r`. Typing at the end of the line writes only the typed character, so
//! a transcript reads as it did with the kernel's echo.
//!
//! The console terminal types no bytes for the arrow keys, Home/End or
//! Delete yet (Aetherion issue #34); there the `^` keys above do the same.

use std::io::{self, Read, Write};

/// History lines kept for the session.
pub const HISTORY_MAX: usize = 500;

/// How the editor redraws its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draw {
    /// `CSI K` and `CSI n C` (VT100 and later).
    Ansi,
    /// Text, spaces and `\r` only.
    Plain,
}

impl Draw {
    /// The mode for a `TERM` value: `Ansi` for VT100-family terminals,
    /// `Plain` for the console (`linux`) and anything unknown.
    pub fn for_term(term: Option<&str>) -> Draw {
        match term {
            Some(t) if ["vt1", "vt2", "xterm", "screen", "tmux", "rxvt"].iter().any(|p| t.starts_with(p)) => Draw::Ansi,
            _ => Draw::Plain,
        }
    }
}

/// What [`Editor::read_line`] read.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    /// Enter: the line, without its newline.
    Line(String),
    /// `^C`: the line was abandoned.
    Interrupted,
    /// `^D` on an empty line, or the input ended.
    Eof,
}

/// A decoded key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    WordLeft,
    WordRight,
    KillWordBack,
    KillWordForward,
    /// `^` + a letter (lower case) not given another meaning.
    Ctrl(u8),
    /// A sequence the editor does not use.
    Ignore,
    /// The input ended.
    Closed,
}

/// The line editor and its history.
#[derive(Debug)]
pub struct Editor {
    draw: Draw,
    history: Vec<String>,
}

/// One line being edited, and what its row shows.
struct Line {
    buf: Vec<char>,
    pos: usize,
    /// First character shown (sideways scroll).
    off: usize,
    /// Columns the row shows (prompt included) since the last redraw.
    shown: usize,
}

impl Line {
    fn new(text: Vec<char>) -> Line {
        let pos = text.len();
        Line { buf: text, pos, off: 0, shown: 0 }
    }

    fn set(&mut self, text: &str) {
        self.buf = text.chars().collect();
        self.pos = self.buf.len();
    }

    fn word_left(&self) -> usize {
        let mut p = self.pos;
        while p > 0 && !self.buf[p - 1].is_alphanumeric() {
            p -= 1;
        }
        while p > 0 && self.buf[p - 1].is_alphanumeric() {
            p -= 1;
        }
        p
    }

    fn word_right(&self) -> usize {
        let mut p = self.pos;
        while p < self.buf.len() && !self.buf[p].is_alphanumeric() {
            p += 1;
        }
        while p < self.buf.len() && self.buf[p].is_alphanumeric() {
            p += 1;
        }
        p
    }

    /// `^W`: the blank-separated word before the cursor.
    fn unix_word_left(&self) -> usize {
        let mut p = self.pos;
        while p > 0 && self.buf[p - 1].is_whitespace() {
            p -= 1;
        }
        while p > 0 && !self.buf[p - 1].is_whitespace() {
            p -= 1;
        }
        p
    }
}

/// Reverse search state (`^R`).
struct Search {
    query: String,
    /// History index of the match shown.
    at: Option<usize>,
    /// The line as it was before `^R`.
    before: Vec<char>,
}

impl Default for Editor {
    fn default() -> Self {
        Editor::new(Draw::Plain)
    }
}

impl Editor {
    /// An editor with empty history.
    pub fn new(draw: Draw) -> Editor {
        Editor { draw, history: Vec::new() }
    }

    /// The history, oldest first.
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Remember `line` (not blank lines, nor the same line twice in a row).
    pub fn add_history(&mut self, line: &str) {
        if line.trim().is_empty() || self.history.last().is_some_and(|l| l == line) {
            return;
        }
        if self.history.len() == HISTORY_MAX {
            self.history.remove(0);
        }
        self.history.push(line.to_string());
    }

    /// Read one line from `input`, drawing on `out` after `prompt` (which
    /// may hold SGR colour sequences). `width` gives the terminal's columns;
    /// it is asked again on every key, so a resize shows at the next key.
    pub fn read_line<R: Read, W: Write>(
        &mut self,
        prompt: &str,
        mut width: impl FnMut() -> usize,
        input: &mut R,
        out: &mut W,
    ) -> io::Result<Input> {
        let pw = visible_width(prompt);
        let mut line = Line::new(Vec::new());
        let mut hist: Option<usize> = None;
        let mut saved: Vec<char> = Vec::new();
        let mut search: Option<Search> = None;
        line.shown = pw;
        out.write_all(prompt.as_bytes())?;
        out.flush()?;
        loop {
            let key = read_key(input)?;
            let cols = width().max(pw + 2);
            if let Some(s) = search.as_mut() {
                match key {
                    Key::Char(c) => {
                        s.query.push(c);
                        s.at = self.find(&s.query, s.at.map_or(self.history.len(), |i| i + 1));
                    }
                    Key::Backspace => {
                        s.query.pop();
                        s.at = self.find(&s.query, self.history.len());
                    }
                    Key::Ctrl(b'r') => {
                        if let Some(i) = s.at {
                            s.at = self.find(&s.query, i).or(s.at);
                        }
                    }
                    Key::Ctrl(b'c' | b'g') => {
                        line = Line::new(std::mem::take(&mut s.before));
                        search = None;
                        self.redraw(out, prompt, pw, cols, &mut line)?;
                        continue;
                    }
                    Key::Closed => return Ok(Input::Eof),
                    other => {
                        if let Some(i) = s.at {
                            line.set(&self.history[i]);
                        }
                        search = None;
                        self.redraw(out, prompt, pw, cols, &mut line)?;
                        if other == Key::Enter {
                            out.write_all(b"\n")?;
                            out.flush()?;
                            return Ok(Input::Line(line.buf.iter().collect()));
                        }
                        if other == Key::Ignore {
                            continue;
                        }
                        // Any other key edits the accepted line.
                        if self.edit(other, &mut line, &mut hist, &mut saved, out, prompt, pw, cols)? {
                            return Ok(Input::Line(line.buf.iter().collect()));
                        }
                        continue;
                    }
                }
                if let Some(s) = search.as_ref() {
                    self.draw_search(out, s, cols, &mut line)?;
                }
                continue;
            }
            match key {
                Key::Closed => return Ok(Input::Eof),
                Key::Ctrl(b'c') => {
                    out.write_all(b"^C\n")?;
                    out.flush()?;
                    return Ok(Input::Interrupted);
                }
                Key::Ctrl(b'd') if line.buf.is_empty() => return Ok(Input::Eof),
                Key::Ctrl(b'r') => {
                    let s = Search { query: String::new(), at: None, before: line.buf.clone() };
                    self.draw_search(out, &s, cols, &mut line)?;
                    search = Some(s);
                }
                other => {
                    if self.edit(other, &mut line, &mut hist, &mut saved, out, prompt, pw, cols)? {
                        return Ok(Input::Line(line.buf.iter().collect()));
                    }
                }
            }
        }
    }

    /// Apply one editing key; `true` when Enter finished the line.
    #[allow(clippy::too_many_arguments)]
    fn edit<W: Write>(
        &self,
        key: Key,
        line: &mut Line,
        hist: &mut Option<usize>,
        saved: &mut Vec<char>,
        out: &mut W,
        prompt: &str,
        pw: usize,
        cols: usize,
    ) -> io::Result<bool> {
        let avail = cols - pw - 1;
        match key {
            Key::Enter => {
                out.write_all(b"\n")?;
                out.flush()?;
                return Ok(true);
            }
            Key::Char(c) => {
                let at_end = line.pos == line.buf.len();
                line.buf.insert(line.pos, c);
                line.pos += 1;
                if at_end && line.pos - line.off < avail && line.shown == pw + line.pos - line.off - 1 {
                    let mut b = [0; 4];
                    out.write_all(c.encode_utf8(&mut b).as_bytes())?;
                    line.shown += 1;
                    out.flush()?;
                    return Ok(false);
                }
            }
            Key::Backspace => {
                if line.pos == 0 {
                    return Ok(false);
                }
                let at_end = line.pos == line.buf.len();
                line.pos -= 1;
                line.buf.remove(line.pos);
                if at_end && line.off == 0 && line.shown == pw + line.pos + 1 {
                    out.write_all(b"\x08 \x08")?;
                    line.shown -= 1;
                    out.flush()?;
                    return Ok(false);
                }
            }
            Key::Delete | Key::Ctrl(b'd') => {
                if line.pos == line.buf.len() {
                    return Ok(false);
                }
                line.buf.remove(line.pos);
            }
            Key::Left | Key::Ctrl(b'b') => line.pos = line.pos.saturating_sub(1),
            Key::Right | Key::Ctrl(b'f') => line.pos = (line.pos + 1).min(line.buf.len()),
            Key::Home | Key::Ctrl(b'a') => line.pos = 0,
            Key::End | Key::Ctrl(b'e') => line.pos = line.buf.len(),
            Key::WordLeft => line.pos = line.word_left(),
            Key::WordRight => line.pos = line.word_right(),
            Key::KillWordBack => {
                let p = line.word_left();
                line.buf.drain(p..line.pos);
                line.pos = p;
            }
            Key::Ctrl(b'w') => {
                let p = line.unix_word_left();
                line.buf.drain(p..line.pos);
                line.pos = p;
            }
            Key::KillWordForward => {
                let p = line.word_right();
                line.buf.drain(line.pos..p);
            }
            Key::Ctrl(b'u') => {
                line.buf.drain(..line.pos);
                line.pos = 0;
            }
            Key::Ctrl(b'k') => line.buf.truncate(line.pos),
            Key::Up | Key::Ctrl(b'p') => {
                let i = match *hist {
                    _ if self.history.is_empty() => return Ok(false),
                    None => {
                        *saved = line.buf.clone();
                        self.history.len() - 1
                    }
                    Some(0) => return Ok(false),
                    Some(i) => i - 1,
                };
                *hist = Some(i);
                line.set(&self.history[i]);
            }
            Key::Down | Key::Ctrl(b'n') => match *hist {
                None => return Ok(false),
                Some(i) if i + 1 < self.history.len() => {
                    *hist = Some(i + 1);
                    line.set(&self.history[i + 1]);
                }
                Some(_) => {
                    *hist = None;
                    line.buf = std::mem::take(saved);
                    line.pos = line.buf.len();
                }
            },
            Key::Ctrl(b'l') => {
                match self.draw {
                    Draw::Ansi => out.write_all(b"\x1b[H\x1b[2J")?,
                    Draw::Plain => out.write_all(b"\n")?,
                }
                line.shown = 0;
            }
            _ => return Ok(false),
        }
        self.redraw(out, prompt, pw, cols, line)?;
        Ok(false)
    }

    /// Show the search prompt and its match on the row (the edited line's
    /// `shown` follows the row).
    fn draw_search<W: Write>(&self, out: &mut W, s: &Search, cols: usize, line: &mut Line) -> io::Result<()> {
        let label = format!("(reverse-i-search)`{}': ", s.query);
        let mut shown = Line::new(Vec::new());
        if let Some(h) = s.at.map(|i| &self.history[i]) {
            shown.set(h);
            if let Some(b) = h.find(&s.query) {
                shown.pos = h[..b].chars().count();
            }
        }
        shown.shown = line.shown;
        self.redraw(out, &label, visible_width(&label), cols, &mut shown)?;
        line.shown = shown.shown;
        Ok(())
    }

    /// The newest history line before index `before` that contains `query`.
    fn find(&self, query: &str, before: usize) -> Option<usize> {
        self.history[..before.min(self.history.len())].iter().rposition(|h| h.contains(query))
    }

    /// Redraw the row: `prompt` (`pw` columns wide), the visible part of the
    /// line, the cursor at `line.pos`.
    fn redraw<W: Write>(&self, out: &mut W, prompt: &str, pw: usize, cols: usize, line: &mut Line) -> io::Result<()> {
        let avail = cols.saturating_sub(pw + 1).max(1);
        line.off = line.off.min((line.buf.len() + 1).saturating_sub(avail));
        if line.pos < line.off {
            line.off = line.pos;
        }
        if line.pos >= line.off + avail {
            line.off = line.pos + 1 - avail;
        }
        let end = line.buf.len().min(line.off + avail);
        let vis: String = line.buf[line.off..end].iter().collect();
        let n = end - line.off;
        let col = line.pos - line.off;
        let mut s = String::from("\r");
        s.push_str(prompt);
        s.push_str(&vis);
        match self.draw {
            Draw::Ansi => {
                s.push_str("\x1b[K\r");
                if pw + col > 0 {
                    s.push_str(&format!("\x1b[{}C", pw + col));
                }
            }
            Draw::Plain => {
                s.extend(std::iter::repeat_n(' ', line.shown.saturating_sub(pw + n)));
                s.push('\r');
                s.push_str(prompt);
                s.extend(&line.buf[line.off..line.off + col]);
            }
        }
        line.shown = pw + n;
        out.write_all(s.as_bytes())?;
        out.flush()
    }
}

/// Columns `s` takes, leaving out escape sequences.
pub fn visible_width(s: &str) -> usize {
    let mut n = 0;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        break;
                    }
                }
            }
        } else if !c.is_control() {
            n += 1;
        }
    }
    n
}

/// The next byte, `None` at end of input.
fn byte<R: Read>(r: &mut R) -> io::Result<Option<u8>> {
    let mut b = [0u8];
    loop {
        match r.read(&mut b) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(b[0])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Decode the next key.
fn read_key<R: Read>(r: &mut R) -> io::Result<Key> {
    let Some(b) = byte(r)? else { return Ok(Key::Closed) };
    Ok(match b {
        b'\r' | b'\n' => Key::Enter,
        0x7f | 0x08 => Key::Backspace,
        0x1b => escape(r)?,
        0x01..=0x1a => Key::Ctrl(b - 1 + b'a'),
        0x20..=0x7e => Key::Char(char::from(b)),
        0xc0..=0xf7 => {
            let n = if b >= 0xf0 {
                3
            } else if b >= 0xe0 {
                2
            } else {
                1
            };
            let mut v = [b, 0, 0, 0];
            for slot in v.iter_mut().skip(1).take(n) {
                match byte(r)? {
                    Some(c) => *slot = c,
                    None => return Ok(Key::Closed),
                }
            }
            std::str::from_utf8(&v[..=n]).ok().and_then(|s| s.chars().next()).map_or(Key::Ignore, Key::Char)
        }
        _ => Key::Ignore,
    })
}

/// A key that starts with `ESC`: a CSI or SS3 sequence, or Alt + a key.
fn escape<R: Read>(r: &mut R) -> io::Result<Key> {
    let Some(b) = byte(r)? else { return Ok(Key::Closed) };
    Ok(match b {
        b'[' => {
            let mut params = String::new();
            let fin = loop {
                match byte(r)? {
                    None => return Ok(Key::Closed),
                    Some(c @ 0x30..=0x3f) => params.push(char::from(c)),
                    Some(0x20..=0x2f) => {}
                    Some(c) => break c,
                }
            };
            let mut nums = params.split(';').map(|p| p.parse::<u32>().unwrap_or(0));
            let first = nums.next().unwrap_or(0);
            let modifier = nums.next().unwrap_or(1);
            let word = matches!(modifier, 3 | 5);
            match fin {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' if word => Key::WordRight,
                b'D' if word => Key::WordLeft,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                b'~' => match first {
                    1 | 7 => Key::Home,
                    4 | 8 => Key::End,
                    3 => Key::Delete,
                    _ => Key::Ignore,
                },
                _ => Key::Ignore,
            }
        }
        b'O' => match byte(r)? {
            None => Key::Closed,
            Some(b'A') => Key::Up,
            Some(b'B') => Key::Down,
            Some(b'C') => Key::Right,
            Some(b'D') => Key::Left,
            Some(b'H') => Key::Home,
            Some(b'F') => Key::End,
            Some(_) => Key::Ignore,
        },
        0x7f | 0x08 => Key::KillWordBack,
        b'b' => Key::WordLeft,
        b'f' => Key::WordRight,
        b'd' => Key::KillWordForward,
        b'\r' => Key::Enter,
        _ => Key::Ignore,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ed: &mut Editor, keys: &[u8], width: usize) -> (Input, String) {
        let mut out = Vec::new();
        let r = ed.read_line("$ ", || width, &mut &keys[..], &mut out).expect("in memory");
        (r, String::from_utf8_lossy(&out).into_owned())
    }

    fn line(ed: &mut Editor, keys: &[u8]) -> String {
        match run(ed, keys, 80).0 {
            Input::Line(l) => l,
            other => panic!("no line: {other:?}"),
        }
    }

    #[test]
    fn typing_at_the_end_echoes_only_the_characters() {
        for draw in [Draw::Ansi, Draw::Plain] {
            let mut ed = Editor::new(draw);
            let (r, out) = run(&mut ed, b"echo hi\r", 80);
            assert_eq!(r, Input::Line("echo hi".into()));
            assert_eq!(out, "$ echo hi\n");
        }
    }

    #[test]
    fn backspace_at_the_end_erases_in_place() {
        let mut ed = Editor::new(Draw::Plain);
        let (r, out) = run(&mut ed, b"ab\x7fc\r", 80);
        assert_eq!(r, Input::Line("ac".into()));
        assert_eq!(out, "$ ab\x08 \x08c\n");
    }

    #[test]
    fn cursor_keys_edit_in_the_middle() {
        let mut ed = Editor::new(Draw::Ansi);
        // "echo wrld", Left x3, insert "o", Home, Delete, "E".
        assert_eq!(line(&mut ed, b"echo wrld\x1b[D\x1b[D\x1b[Do\x1b[H\x1b[3~E\r"), "Echo world");
        // SS3 arrows and ^B/^F/^A/^E do the same.
        assert_eq!(line(&mut ed, b"ac\x1bODb\x01X\x05Y\x02\x02\x06Z\r"), "XabcZY");
    }

    #[test]
    fn plain_redraw_uses_only_text_spaces_and_cr() {
        let mut ed = Editor::new(Draw::Plain);
        let (_, out) = run(&mut ed, b"abc\x02\x7f\r", 80);
        assert!(!out.contains('\x1b'), "{out:?}");
        // Deleting "b": the row is rewritten, a space covers the old "c", and
        // the prompt and "a" are written again to place the cursor.
        assert!(out.ends_with("\r$ ac \r$ a\n"), "{out:?}");
    }

    #[test]
    fn ansi_redraw_erases_and_moves() {
        let mut ed = Editor::new(Draw::Ansi);
        let (_, out) = run(&mut ed, b"abc\x1b[D\x1b[D\r", 80);
        assert!(out.ends_with("\r$ abc\x1b[K\r\x1b[3C\n"), "{out:?}");
    }

    #[test]
    fn kills() {
        let mut ed = Editor::new(Draw::Ansi);
        assert_eq!(line(&mut ed, b"rm -rf /tmp/x\x17\x17ls\r"), "rm ls");
        assert_eq!(line(&mut ed, b"one two three\x1b\x7f\x1b\x7fX\r"), "one X");
        assert_eq!(line(&mut ed, b"abc def\x01\x1bd\r"), " def");
        assert_eq!(line(&mut ed, b"keep cut\x1b[D\x1b[D\x1b[D\x0b\r"), "keep ");
        assert_eq!(line(&mut ed, b"cut keep\x1b[1;5D\x15\r"), "keep");
        assert_eq!(line(&mut ed, b"a b\x01\x1b[1;5Cc\r"), "ac b");
    }

    #[test]
    fn ctrl_c_abandons_and_ctrl_d_ends_only_an_empty_line() {
        let mut ed = Editor::new(Draw::Plain);
        let (r, out) = run(&mut ed, b"echo no\x03", 80);
        assert_eq!(r, Input::Interrupted);
        assert!(out.ends_with("^C\n"));
        assert_eq!(run(&mut ed, b"\x04", 80).0, Input::Eof);
        assert_eq!(line(&mut ed, b"ab\x01\x04\r"), "b");
        assert_eq!(run(&mut ed, b"partial", 80).0, Input::Eof);
    }

    #[test]
    fn history_up_down_and_the_line_being_typed() {
        let mut ed = Editor::new(Draw::Ansi);
        for l in ["first", "second", "second", "  "] {
            ed.add_history(l);
        }
        assert_eq!(ed.history(), ["first", "second"]);
        assert_eq!(line(&mut ed, b"\x1b[A\r"), "second");
        assert_eq!(line(&mut ed, b"\x1b[A\x1b[A\x1b[A\r"), "first");
        assert_eq!(line(&mut ed, b"new\x10\x10\x0e\x0e\r"), "new");
        assert_eq!(line(&mut ed, b"\x1b[A\x1b[A\x1b[B!\r"), "second!");
        for i in 0..HISTORY_MAX + 3 {
            ed.add_history(&format!("l{i}"));
        }
        assert_eq!(ed.history().len(), HISTORY_MAX);
        assert_eq!(ed.history()[0], "l3");
    }

    #[test]
    fn reverse_search() {
        let mut ed = Editor::new(Draw::Ansi);
        for l in ["cat /etc/motd", "ls /bin", "cat /proc/meminfo", "ps"] {
            ed.add_history(l);
        }
        // ^R cat: the newest match; Enter runs it.
        assert_eq!(line(&mut ed, b"\x12cat\r"), "cat /proc/meminfo");
        // ^R again: the one before; End accepts it for editing.
        assert_eq!(line(&mut ed, b"\x12cat\x12\x1b[F!\r"), "cat /etc/motd!");
        // Backspace in the query widens it again.
        assert_eq!(line(&mut ed, b"\x12lsx\x7f\r"), "ls /bin");
        // ^G gives back the line typed before ^R.
        assert_eq!(line(&mut ed, b"mine\x12ps\x07\r"), "mine");
        // No match: Enter runs the (empty) line.
        assert_eq!(line(&mut ed, b"\x12zzz\r"), "");
    }

    #[test]
    fn long_lines_scroll_sideways_and_never_leave_the_row() {
        let mut ed = Editor::new(Draw::Ansi);
        let text = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let mut keys = text.to_vec();
        keys.extend_from_slice(b"\x01\r");
        let (r, out) = run(&mut ed, &keys, 12);
        assert_eq!(r, Input::Line(String::from_utf8_lossy(text).into_owned()));
        // 12 columns, 2 for the prompt, 1 kept free: 9 characters at a time.
        for row in out.split('\r').filter(|r| r.starts_with("$ ")) {
            assert!(visible_width(row.trim_end_matches('\n')) <= 11, "{row:?}");
        }
        // Home shows the start again.
        assert!(out.contains("\r$ 012345678\x1b[K\r\x1b[2C"), "{out:?}");
    }

    #[test]
    fn utf8_and_prompt_colours() {
        let mut ed = Editor::new(Draw::Ansi);
        let mut out = Vec::new();
        let keys = "héllo ✔\x1b[DX\r".as_bytes();
        let prompt = "\x1b[1;32mroot\x1b[0m# ";
        let r = ed.read_line(prompt, || 80, &mut &keys[..], &mut out).expect("in memory");
        assert_eq!(r, Input::Line("héllo X✔".into()));
        assert_eq!(visible_width(prompt), 6);
        // The cursor goes after the prompt's 6 columns and "héllo X".
        assert!(String::from_utf8_lossy(&out).contains("\x1b[13C"));
    }

    #[test]
    fn term_values() {
        assert_eq!(Draw::for_term(Some("vt100")), Draw::Ansi);
        assert_eq!(Draw::for_term(Some("xterm-256color")), Draw::Ansi);
        assert_eq!(Draw::for_term(Some("linux")), Draw::Plain);
        assert_eq!(Draw::for_term(None), Draw::Plain);
    }
}
