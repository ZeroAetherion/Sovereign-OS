// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! A VT100/xterm-subset terminal screen: a grid of styled cells, a cursor,
//! and the parser that applies a program's output to them.
//!
//! What it understands: UTF-8 text with deferred wrap at the last column;
//! `BS`, `HT` (stops every 8 columns), `LF`/`VT`/`FF`, `CR`; `ESC 7`/`8`
//! (save/restore cursor), `ESC D`/`E`/`M` (index, next line, reverse
//! index), `ESC c` (reset); CSI `A B C D E F G H f d` (cursor), `J K X`
//! (erase), `L M` (insert/delete lines), `@ P` (insert/delete
//! characters), `S T` (scroll), `r` (scroll region), `s u` (save/restore),
//! `m` (SGR: bold, inverse, the 8 + 8 colours and default), `n` (status
//! and cursor position reports, answered through [`Screen::take_replies`])
//! and `?25 h/l` (cursor shown/hidden). Everything else (OSC strings,
//! charset designations, other modes) is consumed and ignored, so it never
//! prints garbage. Parameters are capped (16 of them, values up to 9999).

/// A colour: the terminal's default or one of the 16 palette entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    /// Default foreground or background.
    Default,
    /// Palette index 0..=15 (8..=15 are the bright ones).
    Index(u8),
}

/// How a cell is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    /// Foreground.
    pub fg: Colour,
    /// Background.
    pub bg: Colour,
    /// Bold (drawn bright).
    pub bold: bool,
    /// Foreground and background swapped.
    pub inverse: bool,
}

impl Style {
    /// Default colours, no attributes.
    pub const PLAIN: Style = Style { fg: Colour::Default, bg: Colour::Default, bold: false, inverse: false };
}

/// One character cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// What it shows (`' '` when blank).
    pub ch: char,
    /// How.
    pub style: Style,
}

impl Cell {
    const BLANK: Cell = Cell { ch: ' ', style: Style::PLAIN };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    /// `ESC (` and friends: one more byte names a charset (ignored).
    Charset,
    Csi,
    /// An OSC string, up to `BEL` or `ESC \`.
    Osc,
    /// `ESC` inside an OSC string (`\` ends it).
    OscEscape,
}

const MAX_PARAMS: usize = 16;
const MAX_PARAM: u16 = 9999;

/// The screen.
#[derive(Clone, Debug)]
pub struct Screen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    x: usize,
    y: usize,
    /// The last column was written: the next printable wraps first.
    wrap_pending: bool,
    style: Style,
    saved: (usize, usize, Style),
    /// Scroll region, inclusive rows.
    top: usize,
    bottom: usize,
    cursor_visible: bool,
    /// Rows changed since [`Screen::take_dirty`].
    dirty: Vec<bool>,
    state: State,
    params: Vec<u16>,
    private: bool,
    /// A UTF-8 sequence in progress: bytes so far and bytes still to come.
    utf8: (u32, u8),
    replies: Vec<u8>,
}

impl Screen {
    /// A blank `cols` x `rows` screen (each at least 1).
    pub fn new(cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.max(1), rows.max(1));
        Self {
            cols,
            rows,
            cells: vec![Cell::BLANK; cols * rows],
            x: 0,
            y: 0,
            wrap_pending: false,
            style: Style::PLAIN,
            saved: (0, 0, Style::PLAIN),
            top: 0,
            bottom: rows - 1,
            cursor_visible: true,
            dirty: vec![true; rows],
            state: State::Ground,
            params: Vec::new(),
            private: false,
            utf8: (0, 0),
            replies: Vec::new(),
        }
    }

    /// `(columns, rows)`.
    pub const fn size(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// Cursor `(column, row)`.
    pub const fn cursor(&self) -> (usize, usize) {
        (self.x, self.y)
    }

    /// Whether the cursor is shown (`CSI ?25 h/l`).
    pub const fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    /// The cell at (`x`, `y`) (blank outside the screen).
    pub fn cell(&self, x: usize, y: usize) -> Cell {
        if x < self.cols && y < self.rows { self.cells[y * self.cols + x] } else { Cell::BLANK }
    }

    /// Row `y` as text, trailing blanks removed.
    pub fn row_text(&self, y: usize) -> String {
        let s: String = (0..self.cols).map(|x| self.cell(x, y).ch).collect();
        s.trim_end().to_string()
    }

    /// Change the size to `cols` x `rows` (each at least 1), as a resized
    /// window does: the text keeps its place from the top-left, rows that
    /// no longer fit go off the top when the cursor would fall below the
    /// screen (so the cursor's line stays in view), the scroll region
    /// becomes the whole screen and everything is redrawn.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let drop = (self.y + 1).saturating_sub(rows);
        let mut cells = vec![Cell::BLANK; cols * rows];
        for y in 0..rows.min(self.rows - drop) {
            let n = cols.min(self.cols);
            let src = (y + drop) * self.cols;
            cells[y * cols..y * cols + n].copy_from_slice(&self.cells[src..src + n]);
        }
        self.cells = cells;
        (self.cols, self.rows) = (cols, rows);
        self.y -= drop;
        self.x = self.x.min(cols - 1);
        self.wrap_pending = false;
        self.saved.0 = self.saved.0.min(cols - 1);
        self.saved.1 = self.saved.1.saturating_sub(drop).min(rows - 1);
        (self.top, self.bottom) = (0, rows - 1);
        self.dirty = vec![true; rows];
    }

    /// Rows changed since the last call, as a flag per row.
    pub fn take_dirty(&mut self) -> Vec<bool> {
        std::mem::replace(&mut self.dirty, vec![false; self.rows])
    }

    /// Bytes the terminal must send back to the program (answers to status
    /// requests).
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }

    fn touch(&mut self, y: usize) {
        if let Some(d) = self.dirty.get_mut(y) {
            *d = true;
        }
    }

    fn touch_range(&mut self, from: usize, to: usize) {
        for y in from..=to.min(self.rows - 1) {
            self.touch(y);
        }
    }

    /// A blank cell in the current background.
    fn blank(&self) -> Cell {
        Cell { ch: ' ', style: Style { bg: self.style.bg, ..Style::PLAIN } }
    }

    /// Apply a program's output.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.state {
            State::Ground => self.ground(b),
            State::Escape => self.escape(b),
            State::Charset => self.state = State::Ground,
            State::Csi => self.csi(b),
            State::Osc => match b {
                0x07 => self.state = State::Ground,
                0x1b => self.state = State::OscEscape,
                _ => {}
            },
            State::OscEscape => self.state = if b == b'\\' { State::Ground } else { State::Osc },
        }
    }

    fn ground(&mut self, b: u8) {
        // UTF-8 continuation.
        if self.utf8.1 > 0 {
            if b & 0xc0 == 0x80 {
                self.utf8.0 = (self.utf8.0 << 6) | u32::from(b & 0x3f);
                self.utf8.1 -= 1;
                if self.utf8.1 == 0 {
                    let c = char::from_u32(self.utf8.0).unwrap_or('\u{fffd}');
                    self.print(c);
                }
                return;
            }
            self.utf8 = (0, 0);
            self.print('\u{fffd}');
        }
        match b {
            0x1b => self.state = State::Escape,
            0x08 => {
                self.wrap_pending = false;
                self.x = self.x.saturating_sub(1);
            }
            b'\t' => {
                self.wrap_pending = false;
                self.x = ((self.x / 8 + 1) * 8).min(self.cols - 1);
            }
            b'\n' | 0x0b | 0x0c => self.linefeed(),
            b'\r' => {
                self.wrap_pending = false;
                self.x = 0;
            }
            0x00..=0x1f | 0x7f => {}
            0x20..=0x7e => self.print(char::from(b)),
            0xc2..=0xdf => self.utf8 = (u32::from(b & 0x1f), 1),
            0xe0..=0xef => self.utf8 = (u32::from(b & 0x0f), 2),
            0xf0..=0xf4 => self.utf8 = (u32::from(b & 0x07), 3),
            _ => self.print('\u{fffd}'),
        }
    }

    fn print(&mut self, c: char) {
        if self.wrap_pending {
            self.wrap_pending = false;
            self.x = 0;
            self.linefeed();
        }
        let i = self.y * self.cols + self.x;
        self.cells[i] = Cell { ch: c, style: self.style };
        self.touch(self.y);
        if self.x + 1 == self.cols {
            self.wrap_pending = true;
        } else {
            self.x += 1;
        }
    }

    fn linefeed(&mut self) {
        self.wrap_pending = false;
        if self.y == self.bottom {
            self.scroll_up(1);
        } else if self.y + 1 < self.rows {
            self.y += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.wrap_pending = false;
        if self.y == self.top {
            self.scroll_down(1);
        } else {
            self.y = self.y.saturating_sub(1);
        }
    }

    /// Move rows `top..=bottom` of the region up by `n`, blanking the
    /// bottom.
    fn scroll_up(&mut self, n: usize) {
        self.shift_rows(self.top, self.bottom, n, true);
    }

    fn scroll_down(&mut self, n: usize) {
        self.shift_rows(self.top, self.bottom, n, false);
    }

    /// Shift rows `from..=to` by `n` (up or down), blanking what is freed.
    fn shift_rows(&mut self, from: usize, to: usize, n: usize, up: bool) {
        if from > to || to >= self.rows {
            return;
        }
        let n = n.min(to - from + 1);
        let blank = self.blank();
        let cols = self.cols;
        let rows: Vec<usize> = (from..=to).collect();
        if up {
            for &y in &rows[..rows.len() - n] {
                let src = (y + n) * cols;
                self.cells.copy_within(src..src + cols, y * cols);
            }
            for &y in &rows[rows.len() - n..] {
                self.cells[y * cols..(y + 1) * cols].fill(blank);
            }
        } else {
            for &y in rows[n..].iter().rev() {
                let src = (y - n) * cols;
                self.cells.copy_within(src..src + cols, y * cols);
            }
            for &y in &rows[..n] {
                self.cells[y * cols..(y + 1) * cols].fill(blank);
            }
        }
        self.touch_range(from, to);
    }

    fn escape(&mut self, b: u8) {
        self.state = State::Ground;
        match b {
            b'[' => {
                self.state = State::Csi;
                self.params.clear();
                self.private = false;
            }
            b']' => self.state = State::Osc,
            b'(' | b')' | b'*' | b'+' => self.state = State::Charset,
            b'7' => self.saved = (self.x, self.y, self.style),
            b'8' => {
                (self.x, self.y, self.style) = self.saved;
                self.x = self.x.min(self.cols - 1);
                self.y = self.y.min(self.rows - 1);
                self.wrap_pending = false;
            }
            b'D' => self.linefeed(),
            b'E' => {
                self.x = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'c' => *self = Screen::new(self.cols, self.rows),
            _ => {}
        }
    }

    fn csi(&mut self, b: u8) {
        match b {
            b'0'..=b'9' => {
                if self.params.is_empty() {
                    self.params.push(0);
                }
                if let Some(p) = self.params.last_mut() {
                    *p = (u32::from(*p) * 10 + u32::from(b - b'0')).min(u32::from(MAX_PARAM)) as u16;
                }
            }
            b';' => {
                if self.params.is_empty() {
                    self.params.push(0);
                }
                if self.params.len() < MAX_PARAMS {
                    self.params.push(0);
                }
            }
            b'?' | b'>' | b'=' => self.private = true,
            0x20..=0x2f | b':' | b'<' => {}
            0x40..=0x7e => {
                self.state = State::Ground;
                self.dispatch(b);
            }
            // A control character inside a sequence: run it, keep parsing.
            0x08 | b'\n' | b'\r' | b'\t' => self.ground(b),
            0x1b => self.state = State::Escape,
            _ => {}
        }
    }

    /// Parameter `i`, with 0 or a missing one meaning `default`.
    fn p(&self, i: usize, default: u16) -> usize {
        usize::from(self.params.get(i).copied().filter(|&v| v != 0).unwrap_or(default))
    }

    fn goto(&mut self, x: usize, y: usize) {
        self.wrap_pending = false;
        self.x = x.min(self.cols - 1);
        self.y = y.min(self.rows - 1);
    }

    fn erase(&mut self, from: usize, to: usize) {
        let blank = self.blank();
        let end = to.min(self.cells.len());
        if from < end {
            self.cells[from..end].fill(blank);
            self.touch_range(from / self.cols, (end - 1) / self.cols);
        }
    }

    fn dispatch(&mut self, f: u8) {
        if self.private {
            if matches!(f, b'h' | b'l') && self.params.contains(&25) {
                self.cursor_visible = f == b'h';
                self.touch(self.y);
            }
            return;
        }
        let (x, y, cols) = (self.x, self.y, self.cols);
        match f {
            b'A' => self.goto(x, y.saturating_sub(self.p(0, 1))),
            b'B' => self.goto(x, y + self.p(0, 1)),
            b'C' => self.goto(x + self.p(0, 1), y),
            b'D' => self.goto(x.saturating_sub(self.p(0, 1)), y),
            b'E' => self.goto(0, y + self.p(0, 1)),
            b'F' => self.goto(0, y.saturating_sub(self.p(0, 1))),
            b'G' | b'`' => self.goto(self.p(0, 1) - 1, y),
            b'd' => self.goto(x, self.p(0, 1) - 1),
            b'H' | b'f' => self.goto(self.p(1, 1) - 1, self.p(0, 1) - 1),
            b'J' => {
                let here = y * cols + x;
                match self.p(0, 0) {
                    0 => self.erase(here, self.cells.len()),
                    1 => self.erase(0, here + 1),
                    _ => self.erase(0, self.cells.len()),
                }
            }
            b'K' => {
                let row = y * cols;
                match self.p(0, 0) {
                    0 => self.erase(row + x, row + cols),
                    1 => self.erase(row, row + x + 1),
                    _ => self.erase(row, row + cols),
                }
            }
            b'X' => {
                let n = self.p(0, 1).min(cols - x);
                self.erase(y * cols + x, y * cols + x + n);
            }
            b'L' | b'M' if (self.top..=self.bottom).contains(&y) => {
                self.shift_rows(y, self.bottom, self.p(0, 1), f == b'M');
                self.x = 0;
                self.wrap_pending = false;
            }
            b'@' | b'P' => {
                let n = self.p(0, 1).min(cols - x);
                let row = &mut self.cells[y * cols..(y + 1) * cols];
                if f == b'@' {
                    row.copy_within(x..cols - n, x + n);
                    row[x..x + n].fill(Cell::BLANK);
                } else {
                    row.copy_within(x + n..cols, x);
                    row[cols - n..].fill(Cell::BLANK);
                }
                self.touch(y);
            }
            b'S' => self.scroll_up(self.p(0, 1)),
            b'T' => self.scroll_down(self.p(0, 1)),
            b'r' => {
                let top = self.p(0, 1) - 1;
                let bottom = self.p(1, self.rows as u16).min(self.rows) - 1;
                if top < bottom {
                    self.top = top;
                    self.bottom = bottom;
                    self.goto(0, 0);
                }
            }
            b's' => self.saved = (x, y, self.style),
            b'u' => {
                let (sx, sy, style) = self.saved;
                self.style = style;
                self.goto(sx, sy);
            }
            b'm' => self.sgr(),
            b'n' => match self.p(0, 0) {
                5 => self.replies.extend_from_slice(b"\x1b[0n"),
                6 => self.replies.extend_from_slice(format!("\x1b[{};{}R", y + 1, x + 1).as_bytes()),
                _ => {}
            },
            _ => {}
        }
    }

    fn sgr(&mut self) {
        if self.params.is_empty() {
            self.style = Style::PLAIN;
            return;
        }
        let mut i = 0;
        while i < self.params.len() {
            let v = self.params[i];
            match v {
                0 => self.style = Style::PLAIN,
                1 => self.style.bold = true,
                22 => self.style.bold = false,
                7 => self.style.inverse = true,
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = Colour::Index((v - 30) as u8),
                39 => self.style.fg = Colour::Default,
                40..=47 => self.style.bg = Colour::Index((v - 40) as u8),
                49 => self.style.bg = Colour::Default,
                90..=97 => self.style.fg = Colour::Index((v - 90 + 8) as u8),
                100..=107 => self.style.bg = Colour::Index((v - 100 + 8) as u8),
                // 256-colour / RGB forms: skip their arguments.
                38 | 48 => {
                    i += match self.params.get(i + 1) {
                        Some(5) => 2,
                        Some(2) => 4,
                        _ => 0,
                    };
                }
                _ => {}
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(cols: usize, rows: usize, input: &str) -> Screen {
        let mut s = Screen::new(cols, rows);
        s.feed(input.as_bytes());
        s
    }

    #[test]
    fn text_wraps_late_and_scrolls() {
        let s = screen(4, 2, "abcd");
        assert_eq!((s.row_text(0), s.cursor()), ("abcd".into(), (3, 0)), "wrap deferred");
        let s = screen(4, 2, "abcde");
        assert_eq!((s.row_text(1), s.cursor()), ("e".into(), (1, 1)));
        let s = screen(4, 2, "abcd\r\n");
        assert_eq!(s.cursor(), (0, 1), "CR LF at the last column: one line, not two");
        let s = screen(4, 2, "1\r\n2\r\n3");
        assert_eq!((s.row_text(0), s.row_text(1)), ("2".into(), "3".into()));
        let s = screen(10, 1, "a\tb\x08c");
        assert_eq!(s.row_text(0), "a       c", "tab to column 8, b, back over it");
        let s = screen(10, 1, "h\u{e9}\u{2588}\u{1f600}");
        assert_eq!(s.row_text(0), "h\u{e9}\u{2588}\u{1f600}");
        let mut s = Screen::new(10, 1);
        s.feed(&[b'a', 0xe9, b'b', 0xff]);
        assert_eq!(s.row_text(0), "a\u{fffd}b\u{fffd}", "bad UTF-8 shows a replacement");
    }

    #[test]
    fn cursor_and_erase_sequences() {
        let s = screen(10, 3, "xxxxxxxxxx\x1b[2;3Hab\x1b[1;1H\x1b[K");
        assert_eq!((s.row_text(0), s.row_text(1)), ("".into(), "  ab".into()));
        let s = screen(10, 3, "0123456789\x1b[1;5H\x1b[1K");
        assert_eq!(s.row_text(0), "     56789");
        let s = screen(10, 3, "a\r\nb\r\nc\x1b[2;1H\x1b[J");
        assert_eq!((s.row_text(0), s.row_text(1), s.row_text(2)), ("a".into(), "".into(), "".into()));
        let s = screen(10, 3, "abc\x1b[2J");
        assert!((0..3).all(|y| s.row_text(y).is_empty()));
        let s = screen(10, 2, "abcdef\x1b[1;2H\x1b[2P\x1b[1@");
        assert_eq!(s.row_text(0), "a def");
        let s = screen(10, 2, "\x1b[5C\x1b[2Ax\x1b[99;99Hy");
        assert_eq!((s.row_text(0), s.row_text(1)), ("     x".into(), "         y".into()));
        let s = screen(10, 1, "abcdef\x1b[3G\x1b[2X");
        assert_eq!(s.row_text(0), "ab  ef");
    }

    #[test]
    fn lines_regions_and_saves() {
        let s = screen(3, 4, "a\r\nb\r\nc\r\nd\x1b[2;1H\x1b[L");
        assert_eq!((1..4).map(|y| s.row_text(y)).collect::<Vec<_>>(), ["", "b", "c"]);
        let s = screen(3, 4, "a\r\nb\r\nc\r\nd\x1b[2;1H\x1b[2M");
        assert_eq!((0..4).map(|y| s.row_text(y)).collect::<Vec<_>>(), ["a", "d", "", ""]);
        // A region scrolls inside itself only.
        let s = screen(3, 4, "top\x1b[2;3r\x1b[2;1H1\r\n2\r\n3");
        assert_eq!((0..4).map(|y| s.row_text(y)).collect::<Vec<_>>(), ["top", "2", "3", ""]);
        let s = screen(5, 2, "ab\x1b7\x1b[2;4Hz\x1b8c");
        assert_eq!((s.row_text(0), s.row_text(1)), ("abc".into(), "   z".into()));
        let s = screen(3, 2, "a\r\nb\x1b[1;1H\x1bMx");
        assert_eq!((s.row_text(0), s.row_text(1)), ("x".into(), "a".into()), "reverse index scrolls down");
    }

    #[test]
    fn styles_replies_and_ignored_sequences() {
        let s = screen(10, 1, "\x1b[1;31ma\x1b[7;42mb\x1b[0mc\x1b[94;38;5;200md");
        assert_eq!(s.cell(0, 0).style, Style { fg: Colour::Index(1), bold: true, ..Style::PLAIN });
        let b = s.cell(1, 0).style;
        assert!(b.inverse && b.bg == Colour::Index(2));
        assert_eq!(s.cell(2, 0).style, Style::PLAIN);
        assert_eq!(s.cell(3, 0).style.fg, Colour::Index(12), "38;5;N skipped whole");
        let mut s = screen(10, 2, "ab\x1b[6n\x1b[5n");
        assert_eq!(s.take_replies(), b"\x1b[1;3R\x1b[0n");
        let s = screen(20, 1, "\x1b]0;title\x07x\x1b]2;t\x1b\\y\x1b(Bz\x1b[?1049h\x1b[>c!");
        assert_eq!(s.row_text(0), "xyz!", "OSC, charsets and private modes print nothing");
        let s = screen(4, 1, "\x1b[?25l");
        assert!(!s.cursor_visible());
        let s = screen(4, 1, &format!("\x1b[{}m\x1b[99999999;5Hx", "1;".repeat(100)));
        assert_eq!(s.row_text(0), "   x", "huge parameters are capped");
    }

    #[test]
    fn dirty_rows() {
        let mut s = Screen::new(4, 3);
        assert_eq!(s.take_dirty(), [true, true, true]);
        s.feed(b"\x1b[2;1Hx");
        assert_eq!(s.take_dirty(), [false, true, false]);
        s.feed(b"\x1b[3;1H\n");
        assert_eq!(s.take_dirty(), [true, true, true], "scrolling moves every row");
    }

    #[test]
    fn resizing_keeps_the_text_and_the_cursor_line() {
        let mut s = screen(10, 4, "one\r\ntwo\r\nthree");
        s.take_dirty();
        // Wider and taller: same text from the top-left, all redrawn.
        s.resize(20, 6);
        assert_eq!(s.size(), (20, 6));
        assert_eq!((s.row_text(0), s.row_text(2)), ("one".into(), "three".into()));
        assert_eq!(s.cursor(), (5, 2));
        assert!(s.take_dirty().iter().all(|d| *d));
        // Shorter than the cursor row: lines leave from the top.
        s.resize(3, 2);
        assert_eq!((s.row_text(0), s.row_text(1)), ("two".into(), "thr".into()));
        assert_eq!(s.cursor(), (2, 1));
        // Output scrolls in the whole new screen.
        s.feed(b"\r\nfo");
        assert_eq!((s.row_text(0), s.row_text(1)), ("thr".into(), "fo".into()));
        s.resize(0, 0);
        assert_eq!(s.size(), (1, 1));
    }
}
