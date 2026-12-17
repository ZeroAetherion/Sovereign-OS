// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! An xterm-compatible terminal screen (`TERM=xterm-256color`): a grid of
//! styled cells, a cursor, scrollback, and the parser that applies a
//! program's output to them.
//!
//! What it understands:
//! - UTF-8 text with deferred wrap at the last column (`?7`), wide
//!   characters as two cells and zero-width ones dropped (Unicode
//!   `unicode-width`); `BS`, `HT` (stops every 8 columns), `LF`/`VT`/`FF`,
//!   `CR`;
//! - `ESC 7`/`8` (save/restore cursor), `ESC D`/`E`/`M` (index, next line,
//!   reverse index), `ESC c` (reset);
//! - CSI `A B C D E F G H f d` (cursor), `J K X` (erase), `L M` (insert/
//!   delete lines), `@ P` (insert/delete characters), `S T` (scroll), `r`
//!   (scroll region), `s u` (save/restore), `SP q` (cursor shape);
//! - SGR `m`: bold, dim, italic, underline, blink (ignored), inverse,
//!   hidden, strike, the 16 colours, 256 colours (`38;5;N`) and 24-bit
//!   colour (`38;2;R;G;B`, also with `:`), defaults;
//! - private modes `?1` (application cursor keys), `?6` (origin), `?7`
//!   (autowrap), `?25` (cursor), `?47`/`?1047`/`?1049` (the alternate
//!   screen), `?1000`/`?1002`/`?1003`/`?1006` (mouse reports), `?1004`
//!   (focus reports), `?2004` (bracketed paste), `?2026` (synchronized
//!   output);
//! - replies, through [`Screen::take_replies`]: DA1 (`CSI c`: a VT220 with
//!   ANSI colour), DA2 (`CSI > c`), DSR `5n`/`6n`, DECRQM (`CSI ? N $ p`),
//!   XTVERSION (`CSI > q`), and the `OSC 10`/`11` colour queries. There is
//!   no answer to `CSI ? u`: Kitty's keyboard protocol is not supported,
//!   and the DA1 that follows such a query tells the program so;
//! - `OSC 0`/`2` (the window title, [`Screen::take_title`]), `OSC 8`
//!   (hyperlinks: the cells printed while one is open carry it,
//!   [`Screen::link_at`]; only `http` and `https` addresses of at most
//!   [`MAX_LINK`] bytes, at most [`MAX_LINKS`] distinct ones a screen)
//!   and `OSC 52` (writing the clipboard, [`Screen::take_clipboard`];
//!   reading it is refused).
//!
//! Everything else (other OSC strings, charset designations, other modes,
//! DCS strings) is consumed and ignored, so it never prints garbage.
//! Parameters are capped (16 of them, values up to 9999).
//!
//! **Scrollback.** Lines that scroll off the top of the primary screen
//! (never the alternate one) are kept, at most [`SCROLLBACK`];
//! [`Screen::scroll_view`] shows older lines, and any output snaps the
//! view back to the bottom.
//!
//! **Resizing** ([`Screen::resize`]) reflows the primary screen as kitty
//! and VTE do: each row remembers whether autowrap continued it on the
//! next one, so the scrollback and the screen are cut back into logical
//! lines and wrapped again at the new width. The cursor stays on the same
//! character; rows that no longer fit above it go into the scrollback, and
//! a taller screen takes them back. Nothing is cleared, so a drag that
//! shrinks a window and grows it again shows the text it had.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

/// Lines of scrollback kept for the primary screen.
pub const SCROLLBACK: usize = 10_000;

/// A colour: the terminal's default, a palette entry, or 24-bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    /// Default foreground or background.
    Default,
    /// Palette index: 0..=15 the 16 colours (8..=15 bright), 16..=231 the
    /// 6x6x6 cube, 232..=255 the grey ramp.
    Index(u8),
    /// 24-bit colour.
    Rgb(u8, u8, u8),
}

/// How a cell is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    /// Foreground.
    pub fg: Colour,
    /// Background.
    pub bg: Colour,
    /// Bold (drawn bright for the 8 base colours).
    pub bold: bool,
    /// Dim (drawn halfway to the background).
    pub dim: bool,
    /// Italic (drawn upright: the bitmap fonts have no italic).
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
    /// Struck through.
    pub strike: bool,
    /// Foreground and background swapped.
    pub inverse: bool,
    /// Not shown (drawn in the background colour).
    pub hidden: bool,
}

impl Style {
    /// Default colours, no attributes.
    pub const PLAIN: Style = Style {
        fg: Colour::Default,
        bg: Colour::Default,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        strike: false,
        inverse: false,
        hidden: false,
    };
}

/// One character cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// What it shows (`' '` when blank, [`Cell::TAIL`] for the right half
    /// of a wide character).
    pub ch: char,
    /// How.
    pub style: Style,
    /// The `OSC 8` hyperlink it belongs to (0: none; else the screen's
    /// link number, [`Screen::link`]).
    pub link: u16,
}

/// A primary-screen row that scrolled off the top.
#[derive(Clone, Debug)]
struct Kept {
    /// Its cells, as wide as the screen was then.
    cells: Vec<Cell>,
    /// Autowrap continued it on the next line.
    wrapped: bool,
}

impl Cell {
    /// The `ch` of the cell a wide character covers on its right.
    pub const TAIL: char = '\0';
    const BLANK: Cell = Cell { ch: ' ', style: Style::PLAIN, link: 0 };
}

/// Which pointer events the program asked to be told about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    /// None (the terminal selects text).
    Off,
    /// Presses and releases (`?1000`).
    Clicks,
    /// Also motion while a button is held (`?1002`).
    Drags,
    /// All motion (`?1003`).
    All,
}

/// The cursor's shape (`DECSCUSR`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    /// A filled cell (the default).
    Block,
    /// A line under the cell.
    Underline,
    /// A bar at the cell's left.
    Bar,
}

/// Modes a program switched on or off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// `?1`: arrows send `ESC O A` instead of `ESC [ A`.
    pub app_cursor: bool,
    /// `?6`: cursor addresses are relative to the scroll region.
    pub origin: bool,
    /// `?7`: text wraps at the last column.
    pub autowrap: bool,
    /// `?1000`/`?1002`/`?1003`.
    pub mouse: Mouse,
    /// `?1006`: mouse reports in the SGR form (`CSI < b;x;y M/m`).
    pub sgr_mouse: bool,
    /// `?1004`: focus in/out reports (`CSI I`/`CSI O`).
    pub focus: bool,
    /// `?2004`: pasted text comes between `CSI 200~` and `CSI 201~`.
    pub bracketed_paste: bool,
    /// `?2026`: hold repaints until the program resets it.
    pub sync: bool,
}

impl Modes {
    const DEFAULT: Modes = Modes {
        app_cursor: false,
        origin: false,
        autowrap: true,
        mouse: Mouse::Off,
        sgr_mouse: false,
        focus: false,
        bracketed_paste: false,
        sync: false,
    };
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
    /// A DCS, SOS, PM or APC string, ignored up to `ESC \`.
    Str,
    StrEscape,
}

const MAX_PARAMS: usize = 16;
const MAX_PARAM: u16 = 9999;
/// The longest OSC string kept (an `OSC 52` of a 48 KiB clipboard).
const MAX_OSC: usize = 65_536;
/// The longest clipboard text a program may set.
pub const MAX_CLIPBOARD: usize = 49_152;
/// The longest `OSC 8` address kept (`app.session.open_url`'s limit).
pub const MAX_LINK: usize = 4096;
/// The most distinct `OSC 8` addresses a screen keeps (scrollback
/// included); a link beyond them prints as plain text.
pub const MAX_LINKS: usize = 256;

/// The screen.
#[derive(Clone, Debug)]
pub struct Screen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    /// The other screen's cells while the alternate screen shows (or the
    /// alternate one's, unused, while the primary shows).
    other: Vec<Cell>,
    /// Per row of `cells`: autowrap continued it on the next row.
    wrapped: Vec<bool>,
    /// The same for `other`.
    other_wrapped: Vec<bool>,
    alt: bool,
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
    shape: CursorShape,
    modes: Modes,
    /// Primary-screen lines that scrolled off the top, oldest first.
    history: VecDeque<Kept>,
    /// How many lines up the view is scrolled (0: the live screen).
    view: usize,
    /// Rows changed since [`Screen::take_dirty`].
    dirty: Vec<bool>,
    state: State,
    params: Vec<u16>,
    /// `?`, `>`, `<` or `=` right after `CSI` (0: none).
    prefix: u8,
    /// The last intermediate byte (`SP`, `$`, ...; 0: none).
    inter: u8,
    /// A `:` separated parameters (the ITU forms of `38`/`48`).
    colon: bool,
    osc: Vec<u8>,
    /// A UTF-8 sequence in progress: bytes so far and bytes still to come.
    utf8: (u32, u8),
    replies: Vec<u8>,
    title: Option<String>,
    clipboard: Option<String>,
    /// The `OSC 8` link the next printed cells carry (0: none).
    link: u16,
    /// Link `n` is `links[n - 1]`.
    links: Vec<String>,
    /// Default colours, for `OSC 10`/`11` answers.
    colours: ((u8, u8, u8), (u8, u8, u8)),
}

impl Screen {
    /// A blank `cols` x `rows` screen (each at least 1).
    pub fn new(cols: usize, rows: usize) -> Self {
        let (cols, rows) = (cols.max(1), rows.max(1));
        Self {
            cols,
            rows,
            cells: vec![Cell::BLANK; cols * rows],
            other: vec![Cell::BLANK; cols * rows],
            wrapped: vec![false; rows],
            other_wrapped: vec![false; rows],
            alt: false,
            x: 0,
            y: 0,
            wrap_pending: false,
            style: Style::PLAIN,
            saved: (0, 0, Style::PLAIN),
            top: 0,
            bottom: rows - 1,
            cursor_visible: true,
            shape: CursorShape::Block,
            modes: Modes::DEFAULT,
            history: VecDeque::new(),
            view: 0,
            dirty: vec![true; rows],
            state: State::Ground,
            params: Vec::new(),
            prefix: 0,
            inter: 0,
            colon: false,
            osc: Vec::new(),
            utf8: (0, 0),
            replies: Vec::new(),
            title: None,
            clipboard: None,
            link: 0,
            links: Vec::new(),
            colours: ((0xff, 0xff, 0xff), (0, 0, 0)),
        }
    }

    /// The default foreground and background, as `OSC 10`/`11` report them.
    pub fn set_colours(&mut self, fg: (u8, u8, u8), bg: (u8, u8, u8)) {
        self.colours = (fg, bg);
    }

    /// `(columns, rows)`.
    pub const fn size(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// Cursor `(column, row)` on the live screen.
    pub const fn cursor(&self) -> (usize, usize) {
        (self.x, self.y)
    }

    /// Whether the cursor is shown: `CSI ?25 h/l`, and not while the view
    /// is scrolled back.
    pub const fn cursor_visible(&self) -> bool {
        self.cursor_visible && self.view == 0
    }

    /// The cursor's shape.
    pub const fn cursor_shape(&self) -> CursorShape {
        self.shape
    }

    /// The modes the program set.
    pub const fn modes(&self) -> Modes {
        self.modes
    }

    /// Whether the alternate screen shows.
    pub const fn alternate(&self) -> bool {
        self.alt
    }

    /// Lines of scrollback.
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// How many lines up the view is.
    pub const fn view(&self) -> usize {
        self.view
    }

    /// Scroll the view `lines` up (positive) or down (negative), within the
    /// scrollback (none on the alternate screen).
    pub fn scroll_view(&mut self, lines: isize) {
        let max = if self.alt { 0 } else { self.history.len() };
        let v = (self.view as isize + lines).clamp(0, max as isize) as usize;
        if v != self.view {
            self.view = v;
            self.dirty = vec![true; self.rows];
        }
    }

    /// The cell shown at (`x`, `y`) of the view (blank outside the screen).
    pub fn cell(&self, x: usize, y: usize) -> Cell {
        if x >= self.cols || y >= self.rows {
            return Cell::BLANK;
        }
        if self.view > 0 {
            let i = self.history.len() - self.view + y;
            if let Some(line) = self.history.get(i) {
                return line.cells.get(x).copied().unwrap_or(Cell::BLANK);
            }
            return self.cells[(i - self.history.len()) * self.cols + x];
        }
        self.cells[y * self.cols + x]
    }

    /// The line shown in the view's top row, counted from the oldest line
    /// of the scrollback (lines of the alternate screen count from 0): the
    /// lines a selection names stay put while the view scrolls.
    pub fn view_top(&self) -> usize {
        if self.alt { 0 } else { self.history.len() - self.view }
    }

    /// Cell `x` of line `line` (counted as [`Screen::view_top`] counts).
    pub fn line_cell(&self, line: usize, x: usize) -> Cell {
        let kept = if self.alt { 0 } else { self.history.len() };
        if line < kept {
            return self.history.get(line).and_then(|l| l.cells.get(x)).copied().unwrap_or(Cell::BLANK);
        }
        let y = line - kept;
        if x >= self.cols || y >= self.rows {
            return Cell::BLANK;
        }
        self.cells[y * self.cols + x]
    }

    /// The text from `(line, column)` `from` to `to` (inclusive, in that
    /// order), lines joined with `\n`, each without trailing blanks.
    pub fn text_between(&self, from: (usize, usize), to: (usize, usize)) -> String {
        let mut out = Vec::new();
        for line in from.0..=to.0 {
            let x0 = if line == from.0 { from.1 } else { 0 };
            let x1 = if line == to.0 { (to.1 + 1).min(self.cols) } else { self.cols };
            let s: String = (x0..x1).map(|x| self.line_cell(line, x).ch).filter(|&c| c != Cell::TAIL).collect();
            out.push(s.trim_end().to_string());
        }
        out.join("\n")
    }

    /// Redraw every row (a selection changed).
    pub fn redraw(&mut self) {
        self.dirty = vec![true; self.rows];
    }

    /// Row `y` of the view as text, trailing blanks removed.
    pub fn row_text(&self, y: usize) -> String {
        let s: String = (0..self.cols).map(|x| self.cell(x, y).ch).filter(|&c| c != Cell::TAIL).collect();
        s.trim_end().to_string()
    }

    /// Change the size to `cols` x `rows` (each at least 1), as a resized
    /// window does. The primary screen and its scrollback are reflowed
    /// (see the module's notes): the cursor stays on its character, rows
    /// that no longer fit above it go into the scrollback and a taller
    /// screen takes them back. The alternate screen keeps its text from
    /// the top-left (its program redraws it). The scroll region becomes
    /// the whole screen and everything is redrawn.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        if (cols, rows) == (self.cols, self.rows) {
            return;
        }
        let (old_cols, old_rows) = (self.cols, self.rows);
        let history = std::mem::take(&mut self.history);
        if self.alt {
            // The primary screen's cursor is the one saved on the way in.
            let at = Cursor { x: self.saved.0, y: self.saved.1, pending: false };
            let (cells, wrapped, history, at) =
                reflow(history, &self.other, &self.other_wrapped, old_cols, at, cols, rows);
            (self.other, self.other_wrapped, self.history) = (cells, wrapped, history);
            (self.saved.0, self.saved.1) = (at.x, at.y);
            self.cells = crop(&self.cells, old_cols, old_rows, cols, rows);
            self.wrapped = vec![false; rows];
            self.x = self.x.min(cols - 1);
            self.y = self.y.min(rows - 1);
            self.wrap_pending = false;
        } else {
            let at = Cursor { x: self.x, y: self.y, pending: self.wrap_pending };
            let (cells, wrapped, history, at) = reflow(history, &self.cells, &self.wrapped, old_cols, at, cols, rows);
            (self.cells, self.wrapped, self.history) = (cells, wrapped, history);
            (self.x, self.y, self.wrap_pending) = (at.x, at.y, at.pending);
            self.other = vec![Cell::BLANK; cols * rows];
            self.other_wrapped = vec![false; rows];
            self.saved.0 = self.saved.0.min(cols - 1);
            self.saved.1 = self.saved.1.min(rows - 1);
        }
        (self.cols, self.rows) = (cols, rows);
        (self.top, self.bottom) = (0, rows - 1);
        self.view = 0;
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

    /// A window title the program set (`OSC 0`/`2`), once.
    pub fn take_title(&mut self) -> Option<String> {
        self.title.take()
    }

    /// The `OSC 8` address of the cell shown at (`x`, `y`) of the view.
    pub fn link_at(&self, x: usize, y: usize) -> Option<&str> {
        self.link(self.cell(x, y).link)
    }

    /// Link number `n`'s address.
    pub fn link(&self, n: u16) -> Option<&str> {
        self.links.get(usize::from(n).checked_sub(1)?).map(String::as_str)
    }

    /// The number of link `uri` (an `http` or `https` address, no space or
    /// control character, at most [`MAX_LINK`] bytes), kept once; 0 for
    /// anything else or when [`MAX_LINKS`] are kept.
    fn link_number(&mut self, uri: &str) -> u16 {
        let lower = uri.get(..8).unwrap_or(uri).to_ascii_lowercase();
        let web = lower.starts_with("https://") || lower.starts_with("http://");
        if !web || uri.len() > MAX_LINK || uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return 0;
        }
        if let Some(i) = self.links.iter().position(|l| l == uri) {
            return (i + 1) as u16;
        }
        if self.links.len() >= MAX_LINKS {
            return 0;
        }
        self.links.push(uri.to_string());
        self.links.len() as u16
    }

    /// Text the program put on the clipboard (`OSC 52`), once.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.clipboard.take()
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
        Cell { ch: ' ', style: Style { bg: self.style.bg, ..Style::PLAIN }, link: 0 }
    }

    /// Apply a program's output. The view snaps back to the live screen.
    pub fn feed(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() && self.view > 0 {
            self.view = 0;
            self.dirty = vec![true; self.rows];
        }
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
                0x07 => self.osc_end(),
                0x1b => self.state = State::OscEscape,
                _ if self.osc.len() < MAX_OSC => self.osc.push(b),
                _ => {}
            },
            State::OscEscape => {
                if b == b'\\' {
                    self.osc_end();
                } else {
                    // Not ST: the string was cut off; this ESC starts a new sequence.
                    self.osc.clear();
                    self.state = State::Escape;
                    self.escape(b);
                }
            }
            State::Str => {
                if b == 0x1b {
                    self.state = State::StrEscape;
                }
            }
            State::StrEscape => self.state = if b == b'\\' { State::Ground } else { State::Str },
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
            b'\n' | 0x0b | 0x0c => {
                // The line ends here (only autowrap continues one).
                self.wrapped[self.y] = false;
                self.linefeed();
            }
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
        let w = match c.width() {
            Some(0) | None => return,
            Some(w) => w.min(2),
        };
        if w == 2 && self.cols < 2 {
            return;
        }
        if self.wrap_pending || (w == 2 && self.x + 1 == self.cols && self.modes.autowrap) {
            if self.modes.autowrap {
                self.x = 0;
                self.wrapped[self.y] = true;
                self.linefeed();
            }
            self.wrap_pending = false;
        }
        if w == 2 && self.x + 1 == self.cols {
            self.x -= 1;
        }
        let row = self.y * self.cols;
        // Writing over half of a wide character blanks its other half.
        for i in [self.x, self.x + w - 1] {
            match self.cells[row + i].ch {
                Cell::TAIL if i > 0 => self.cells[row + i - 1] = Cell::BLANK,
                _ if i + 1 < self.cols && self.cells[row + i + 1].ch == Cell::TAIL => {
                    self.cells[row + i + 1] = Cell::BLANK;
                }
                _ => {}
            }
        }
        self.cells[row + self.x] = Cell { ch: c, style: self.style, link: self.link };
        if w == 2 {
            self.cells[row + self.x + 1] = Cell { ch: Cell::TAIL, style: self.style, link: self.link };
        }
        self.touch(self.y);
        if self.x + w >= self.cols {
            self.x = self.cols - 1;
            self.wrap_pending = self.modes.autowrap;
        } else {
            self.x += w;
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
    /// bottom. Lines leaving the top of the primary screen go to the
    /// scrollback.
    fn scroll_up(&mut self, n: usize) {
        if self.top == 0 && !self.alt {
            for y in 0..n.min(self.bottom + 1) {
                self.keep_line(y);
            }
        }
        self.shift_rows(self.top, self.bottom, n, true);
    }

    /// Row `y` of the live screen into the scrollback.
    fn keep_line(&mut self, y: usize) {
        if self.history.len() == SCROLLBACK {
            self.history.pop_front();
        }
        let cells = self.cells[y * self.cols..(y + 1) * self.cols].to_vec();
        self.history.push_back(Kept { cells, wrapped: self.wrapped[y] });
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
                self.wrapped[y] = self.wrapped[y + n];
            }
            for &y in &rows[rows.len() - n..] {
                self.cells[y * cols..(y + 1) * cols].fill(blank);
                self.wrapped[y] = false;
            }
        } else {
            for &y in rows[n..].iter().rev() {
                let src = (y - n) * cols;
                self.cells.copy_within(src..src + cols, y * cols);
                self.wrapped[y] = self.wrapped[y - n];
            }
            for &y in &rows[..n] {
                self.cells[y * cols..(y + 1) * cols].fill(blank);
                self.wrapped[y] = false;
            }
        }
        // The row above the region no longer continues into it.
        if from > 0 {
            self.wrapped[from - 1] = false;
        }
        self.touch_range(from, to);
    }

    fn escape(&mut self, b: u8) {
        self.state = State::Ground;
        match b {
            b'[' => {
                self.state = State::Csi;
                self.params.clear();
                self.prefix = 0;
                self.inter = 0;
                self.colon = false;
            }
            b']' => {
                self.state = State::Osc;
                self.osc.clear();
            }
            b'P' | b'X' | b'^' | b'_' => self.state = State::Str,
            b'(' | b')' | b'*' | b'+' => self.state = State::Charset,
            b'7' => self.saved = (self.x, self.y, self.style),
            b'8' => self.restore_cursor(),
            b'D' => self.linefeed(),
            b'E' => {
                self.x = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'c' => {
                let colours = self.colours;
                let history = std::mem::take(&mut self.history);
                // The scrollback's cells still name their links.
                let links = std::mem::take(&mut self.links);
                *self = Screen::new(self.cols, self.rows);
                self.colours = colours;
                self.history = history;
                self.links = links;
            }
            _ => {}
        }
    }

    fn restore_cursor(&mut self) {
        (self.x, self.y, self.style) = self.saved;
        self.x = self.x.min(self.cols - 1);
        self.y = self.y.min(self.rows - 1);
        self.wrap_pending = false;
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
            b';' | b':' => {
                self.colon |= b == b':';
                if self.params.is_empty() {
                    self.params.push(0);
                }
                if self.params.len() < MAX_PARAMS {
                    self.params.push(0);
                }
            }
            b'?' | b'>' | b'<' | b'=' => self.prefix = b,
            0x20..=0x2f => self.inter = b,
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

    /// Go to row `y` as the program counts it (inside the region in origin
    /// mode).
    fn goto_row(&mut self, x: usize, y: usize) {
        if self.modes.origin {
            self.goto(x, (self.top + y).min(self.bottom));
        } else {
            self.goto(x, y);
        }
    }

    fn erase(&mut self, from: usize, to: usize) {
        let blank = self.blank();
        let end = to.min(self.cells.len());
        if from < end {
            self.cells[from..end].fill(blank);
            self.touch_range(from / self.cols, (end - 1) / self.cols);
            for y in from.div_ceil(self.cols)..end / self.cols {
                self.wrapped[y] = false;
            }
        }
    }

    fn dispatch(&mut self, f: u8) {
        match (self.prefix, self.inter, f) {
            (b'?', 0, b'h' | b'l') => {
                for i in 0..self.params.len() {
                    self.private_mode(self.params[i], f == b'h');
                }
            }
            (b'?', b'$', b'p') => {
                let n = self.params.first().copied().unwrap_or(0);
                let v = match self.mode_value(n) {
                    Some(true) => 1,
                    Some(false) => 2,
                    None => 0,
                };
                self.replies.extend_from_slice(format!("\x1b[?{n};{v}$y").as_bytes());
            }
            (b'>', 0, b'c') => self.replies.extend_from_slice(b"\x1b[>1;10;0c"),
            (b'>', 0, b'q') => self
                .replies
                .extend_from_slice(format!("\x1bP>|sovereign-terminal {}\x1b\\", env!("CARGO_PKG_VERSION")).as_bytes()),
            (0, b' ', b'q') => {
                self.shape = match self.p(0, 1) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                };
                self.touch(self.y);
            }
            (0, 0, _) => self.plain(f),
            // Kitty keyboard (`?u`, `>u`, `<u`), XTMODKEYS (`>m`) and the
            // rest: no answer, no effect.
            _ => {}
        }
    }

    /// The current value of private mode `n`, if the terminal knows it.
    fn mode_value(&self, n: u16) -> Option<bool> {
        let m = self.modes;
        Some(match n {
            1 => m.app_cursor,
            6 => m.origin,
            7 => m.autowrap,
            25 => self.cursor_visible,
            47 | 1047 | 1049 => self.alt,
            1000 => m.mouse == Mouse::Clicks,
            1002 => m.mouse == Mouse::Drags,
            1003 => m.mouse == Mouse::All,
            1004 => m.focus,
            1006 => m.sgr_mouse,
            2004 => m.bracketed_paste,
            2026 => m.sync,
            _ => return None,
        })
    }

    fn private_mode(&mut self, n: u16, on: bool) {
        let m = &mut self.modes;
        match n {
            1 => m.app_cursor = on,
            6 => {
                m.origin = on;
                self.goto_row(0, 0);
            }
            7 => {
                m.autowrap = on;
                if !on {
                    self.wrap_pending = false;
                }
            }
            25 => {
                self.cursor_visible = on;
                self.touch(self.y);
            }
            47 | 1047 | 1049 => self.alternate_screen(on, n == 1049),
            1000 => m.mouse = if on { Mouse::Clicks } else { Mouse::Off },
            1002 => m.mouse = if on { Mouse::Drags } else { Mouse::Off },
            1003 => m.mouse = if on { Mouse::All } else { Mouse::Off },
            1004 => m.focus = on,
            1006 => m.sgr_mouse = on,
            2004 => m.bracketed_paste = on,
            2026 => m.sync = on,
            _ => {}
        }
    }

    /// Switch to (`on`) or back from the alternate screen; with `cursor`
    /// (`?1049`) the cursor is saved and restored around it. The alternate
    /// screen starts blank.
    fn alternate_screen(&mut self, on: bool, cursor: bool) {
        if on == self.alt {
            return;
        }
        if on && cursor {
            self.saved = (self.x, self.y, self.style);
        }
        std::mem::swap(&mut self.cells, &mut self.other);
        std::mem::swap(&mut self.wrapped, &mut self.other_wrapped);
        self.alt = on;
        if on {
            let blank = self.blank();
            self.cells.fill(blank);
            self.wrapped.fill(false);
        } else if cursor {
            self.restore_cursor();
        }
        (self.top, self.bottom) = (0, self.rows - 1);
        self.view = 0;
        self.wrap_pending = false;
        self.dirty = vec![true; self.rows];
    }

    /// CSI sequences without a prefix or intermediate.
    fn plain(&mut self, f: u8) {
        let (x, y, cols) = (self.x, self.y, self.cols);
        match f {
            b'A' => self.goto(x, y.saturating_sub(self.p(0, 1)).max(if y >= self.top { self.top } else { 0 })),
            b'B' => self.goto(x, (y + self.p(0, 1)).min(if y <= self.bottom { self.bottom } else { self.rows - 1 })),
            b'C' => self.goto(x + self.p(0, 1), y),
            b'D' => self.goto(x.saturating_sub(self.p(0, 1)), y),
            b'E' => self.goto(0, y + self.p(0, 1)),
            b'F' => self.goto(0, y.saturating_sub(self.p(0, 1))),
            b'G' | b'`' => self.goto(self.p(0, 1) - 1, y),
            b'd' => self.goto_row(x, self.p(0, 1) - 1),
            b'H' | b'f' => self.goto_row(self.p(1, 1) - 1, self.p(0, 1) - 1),
            b'J' => {
                let here = y * cols + x;
                match self.p(0, 0) {
                    0 => self.erase(here, self.cells.len()),
                    1 => self.erase(0, here + 1),
                    3 => {
                        self.history.clear();
                        self.view = 0;
                    }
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
                let blank = self.blank();
                let row = &mut self.cells[y * cols..(y + 1) * cols];
                if f == b'@' {
                    row.copy_within(x..cols - n, x + n);
                    row[x..x + n].fill(blank);
                } else {
                    row.copy_within(x + n..cols, x);
                    row[cols - n..].fill(blank);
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
                    self.goto_row(0, 0);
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
                6 => {
                    let row = if self.modes.origin { y - self.top } else { y };
                    self.replies.extend_from_slice(format!("\x1b[{};{}R", row + 1, x + 1).as_bytes());
                }
                _ => {}
            },
            // DA1: a VT220 (62) with ANSI colour (22).
            b'c' if self.p(0, 0) == 0 => self.replies.extend_from_slice(b"\x1b[?62;22c"),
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
            let s = &mut self.style;
            match v {
                0 => *s = Style::PLAIN,
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = true,
                7 => s.inverse = true,
                8 => s.hidden = true,
                9 => s.strike = true,
                21 | 24 => s.underline = false,
                22 => (s.bold, s.dim) = (false, false),
                23 => s.italic = false,
                27 => s.inverse = false,
                28 => s.hidden = false,
                29 => s.strike = false,
                30..=37 => s.fg = Colour::Index((v - 30) as u8),
                39 => s.fg = Colour::Default,
                40..=47 => s.bg = Colour::Index((v - 40) as u8),
                49 => s.bg = Colour::Default,
                90..=97 => s.fg = Colour::Index((v - 90 + 8) as u8),
                100..=107 => s.bg = Colour::Index((v - 100 + 8) as u8),
                38 | 48 => {
                    let at = |k: usize| self.params.get(i + k).copied().unwrap_or(0).min(255) as u8;
                    let (c, used) = match self.params.get(i + 1) {
                        Some(5) => (Some(Colour::Index(at(2))), 2),
                        // `38;2;R;G;B`, or `38:2::R:G:B` with an empty colour space.
                        Some(2) if self.colon && self.params.len() >= i + 6 => {
                            (Some(Colour::Rgb(at(3), at(4), at(5))), 5)
                        }
                        Some(2) => (Some(Colour::Rgb(at(2), at(3), at(4))), 4),
                        _ => (None, 0),
                    };
                    if let Some(c) = c {
                        if v == 38 {
                            self.style.fg = c;
                        } else {
                            self.style.bg = c;
                        }
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// An OSC string ended.
    fn osc_end(&mut self) {
        self.state = State::Ground;
        let s = std::mem::take(&mut self.osc);
        let s = String::from_utf8_lossy(&s);
        let (code, rest) = s.split_once(';').unwrap_or((&s, ""));
        match code {
            "0" | "2" => {
                // At most 256 bytes: the compositor protocol's limit.
                let mut title = String::new();
                for c in rest.chars().filter(|c| !c.is_control()) {
                    if title.len() + c.len_utf8() > 256 {
                        break;
                    }
                    title.push(c);
                }
                self.title = Some(title);
            }
            "10" | "11" if rest == "?" => {
                let (r, g, b) = if code == "10" { self.colours.0 } else { self.colours.1 };
                let hex = |v: u8| format!("{v:02x}{v:02x}");
                self.replies
                    .extend_from_slice(format!("\x1b]{code};rgb:{}/{}/{}\x1b\\", hex(r), hex(g), hex(b)).as_bytes());
            }
            "8" => {
                // `8;PARAMS;URI` opens a link, an empty URI closes it.
                let uri = rest.split_once(';').map_or("", |(_, u)| u);
                self.link = if uri.is_empty() { 0 } else { self.link_number(uri) };
            }
            "52" => {
                // `52;c;BASE64`: set. A query (`?`) is never answered.
                let data = rest.split_once(';').map_or("", |(_, d)| d);
                if data != "?"
                    && let Some(text) = base64(data).and_then(|b| String::from_utf8(b).ok())
                    && text.len() <= MAX_CLIPBOARD
                {
                    self.clipboard = Some(text);
                }
            }
            _ => {}
        }
    }
}

/// The xterm colour of palette entries 16..=255 (the 6x6x6 cube and the
/// grey ramp); `None` for 0..=15, which the terminal's palette gives.
pub fn xterm_colour(i: u8) -> Option<(u8, u8, u8)> {
    match i {
        0..=15 => None,
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            Some((level(n / 36), level(n / 6 % 6), level(n % 6)))
        }
        _ => {
            let v = 8 + 10 * (i - 232);
            Some((v, v, v))
        }
    }
}

/// Decode standard base64 (padding optional); `None` if malformed.
fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// A cursor for [`reflow`]: `pending` = the last column was written and
/// the next printable wraps first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    x: usize,
    y: usize,
    pending: bool,
}

/// `old` (`old_cols` x `old_rows`) cut to `cols` x `rows` from the
/// top-left; a wide character cut in half becomes a blank.
fn crop(old: &[Cell], old_cols: usize, old_rows: usize, cols: usize, rows: usize) -> Vec<Cell> {
    let mut cells = vec![Cell::BLANK; cols * rows];
    let n = cols.min(old_cols);
    for y in 0..rows.min(old_rows) {
        cells[y * cols..y * cols + n].copy_from_slice(&old[y * old_cols..y * old_cols + n]);
        if n < old_cols && old[y * old_cols + n].ch == Cell::TAIL {
            cells[y * cols + n - 1] = Cell::BLANK;
        }
    }
    cells
}

/// A row of a reflowed screen: its cells and whether autowrap continued
/// it on the next one.
type Row = (Vec<Cell>, bool);

/// One logical line wrapped at `cols`: its rows (each `cols` wide, with
/// whether it continues on the next), and where cell `offs[i]` lands (row,
/// column; `None` past the end). A wide character that does not fit at a
/// row's end starts the next row; one that cannot fit at all (one column)
/// becomes a blank.
fn wrap(line: &[Cell], cols: usize, offs: &[usize]) -> (Vec<Row>, Vec<Option<(usize, usize)>>) {
    let mut out = Vec::new();
    let mut at = vec![None; offs.len()];
    let mut row: Vec<Cell> = Vec::with_capacity(cols);
    let mut i = 0;
    while i < line.len() {
        let wide = line[i].ch != Cell::TAIL && line.get(i + 1).is_some_and(|c| c.ch == Cell::TAIL);
        let (cells, w): (&[Cell], usize) = if wide && cols >= 2 {
            (&line[i..i + 2], 2)
        } else if wide || line[i].ch == Cell::TAIL {
            (&[Cell::BLANK], 1)
        } else {
            (&line[i..=i], 1)
        };
        if row.len() + cells.len() > cols {
            row.resize(cols, Cell::BLANK);
            out.push((std::mem::replace(&mut row, Vec::with_capacity(cols)), true));
        }
        for (k, &o) in offs.iter().enumerate() {
            if (i..i + w).contains(&o) {
                at[k] = Some(((row.len() + (o - i)).min(row.len() + cells.len() - 1), out.len()));
            }
        }
        row.extend_from_slice(cells);
        i += if wide { 2 } else { 1 };
    }
    let end = row.len();
    row.resize(cols, Cell::BLANK);
    out.push((row, false));
    for (k, &o) in offs.iter().enumerate() {
        if o == line.len() && at[k].is_none() {
            at[k] = Some((end, out.len() - 1));
        }
    }
    (out, at)
}

/// What [`reflow`] gives back: the screen's cells and wrap flags, the
/// scrollback, the cursor.
type Reflowed = (Vec<Cell>, Vec<bool>, VecDeque<Kept>, Cursor);

/// Reflow a primary screen (`cells`, `wrapped`, `old_cols` wide) and its
/// `history` to `cols` x `rows`: cut both into logical lines (rows that
/// autowrap continued are joined; trailing blanks dropped), wrap each at
/// the new width, and choose the rows shown so the cursor stays on its
/// character: a taller screen takes rows back from the scrollback, a
/// shorter one drops blank rows below the cursor before it sends rows
/// above it into the scrollback.
fn reflow(
    history: VecDeque<Kept>,
    cells: &[Cell],
    wrapped: &[bool],
    old_cols: usize,
    at: Cursor,
    cols: usize,
    rows: usize,
) -> Reflowed {
    let old_rows = wrapped.len();
    let row = |y: usize| &cells[y * old_cols..(y + 1) * old_cols];
    // The last row holding anything, the cursor's at least.
    let last =
        (0..old_rows).rev().find(|&y| y <= at.y || wrapped[y] || row(y).iter().any(|c| *c != Cell::BLANK)).unwrap_or(0);
    // Logical lines, with the offsets of the cursor and of the screen's
    // first cell when they fall in them.
    let mut lines: Vec<(Vec<Cell>, Option<usize>, Option<usize>)> = Vec::new();
    let mut cur: Vec<Cell> = Vec::new();
    let (mut cursor, mut top) = (None, None);
    let kept = history.iter().map(|k| (&k.cells[..], k.wrapped, false, None));
    let shown = (0..=last).map(|y| {
        let here = (y == at.y).then_some(at.x + usize::from(at.pending));
        (row(y), wrapped[y] && y < last, y == 0, here)
    });
    for (cells, continues, first, here) in kept.chain(shown) {
        if first {
            top = Some(cur.len());
        }
        if let Some(x) = here {
            cursor = Some(cur.len() + x);
        }
        cur.extend_from_slice(cells);
        if !continues {
            let mut line = std::mem::take(&mut cur);
            while line.last() == Some(&Cell::BLANK) {
                line.pop();
            }
            if let Some(c) = cursor
                && line.len() < c
            {
                line.resize(c, Cell::BLANK);
            }
            lines.push((line, cursor.take(), top.take()));
        }
    }
    drop(history);
    let mut phys: Vec<Row> = Vec::new();
    let (mut cy, mut cx, mut pending, mut start0) = (0, 0, false, 0);
    for (line, cursor, top) in lines {
        let offs = [cursor.unwrap_or(usize::MAX), top.unwrap_or(usize::MAX)];
        let (mut wrapped, at_) = wrap(&line, cols, &offs);
        let base = phys.len();
        if cursor.is_some() {
            let (x, r) = at_[0].unwrap_or((0, wrapped.len() - 1));
            (cx, cy, pending) = (x, base + r, false);
            if x == cols {
                // Just past a full row: as deferred wrap leaves it.
                (cx, pending) = (cols - 1, true);
                if !at.pending {
                    // The cursor stood on a blank: start the next row.
                    wrapped[r].1 = true;
                    wrapped.push((vec![Cell::BLANK; cols], false));
                    (cx, cy, pending) = (0, base + r + 1, false);
                }
            }
        }
        if top.is_some() {
            start0 = base + at_[1].map_or(wrapped.len() - 1, |(_, r)| r);
        }
        phys.extend(wrapped);
    }
    // The screen's first row: as many rows taken back from the scrollback
    // (or given to it) as the screen grew (or shrank, beyond the blank
    // rows below the cursor), the cursor always in view.
    let start = if rows >= old_rows {
        start0.saturating_sub(rows - old_rows)
    } else {
        start0.max((cy + 1).saturating_sub(rows))
    };
    let start = start.clamp((cy + 1).saturating_sub(rows), cy);
    let mut rest = phys.split_off(start);
    let mut history: VecDeque<Kept> = phys.into_iter().map(|(cells, wrapped)| Kept { cells, wrapped }).collect();
    while history.len() > SCROLLBACK {
        history.pop_front();
    }
    rest.truncate(rows);
    if rest.len() == rows
        && let Some(r) = rest.last_mut()
    {
        r.1 = false;
    }
    let mut cells = Vec::with_capacity(cols * rows);
    let mut flags = Vec::with_capacity(rows);
    for (row, w) in rest {
        cells.extend(row);
        flags.push(w);
    }
    cells.resize(cols * rows, Cell::BLANK);
    flags.resize(rows, false);
    (cells, flags, history, Cursor { x: cx, y: cy - start, pending })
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
        let s = screen(10, 1, "h\u{e9}\u{2588}");
        assert_eq!(s.row_text(0), "h\u{e9}\u{2588}");
        let mut s = Screen::new(10, 1);
        s.feed(&[b'a', 0xe9, b'b', 0xff]);
        assert_eq!(s.row_text(0), "a\u{fffd}b\u{fffd}", "bad UTF-8 shows a replacement");
        // Autowrap off: the last column is overwritten.
        let s = screen(4, 2, "\x1b[?7labcdef");
        assert_eq!((s.row_text(0), s.row_text(1)), ("abcf".into(), "".into()));
    }

    #[test]
    fn wide_and_zero_width_characters() {
        let s = screen(6, 2, "a\u{1f600}b\u{4e2d}");
        assert_eq!(s.row_text(0), "a\u{1f600}b\u{4e2d}");
        assert_eq!(s.cell(2, 0).ch, Cell::TAIL);
        assert_eq!(s.cursor(), (5, 0));
        // A combining accent takes no cell.
        let s = screen(6, 1, "e\u{301}x");
        assert_eq!(s.cursor(), (2, 0));
        // A wide character at the last column wraps first.
        let s = screen(4, 2, "abc\u{4e2d}");
        assert_eq!((s.row_text(0), s.row_text(1)), ("abc".into(), "\u{4e2d}".into()));
        // Overwriting half of one blanks the other half.
        let s = screen(6, 1, "\u{4e2d}\u{4e2d}\x1b[2Gx");
        assert_eq!(s.row_text(0), " x\u{4e2d}");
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
        // Origin mode: addresses count from the region's top.
        let s = screen(3, 4, "\x1b[2;3r\x1b[?6h\x1b[1;1Hx\x1b[9;1Hy");
        assert_eq!((0..4).map(|y| s.row_text(y)).collect::<Vec<_>>(), ["", "x", "y", ""]);
    }

    #[test]
    fn colours_and_attributes() {
        let s = screen(10, 1, "\x1b[1;31ma\x1b[7;42mb\x1b[0mc\x1b[94;38;5;200md");
        assert_eq!(s.cell(0, 0).style, Style { fg: Colour::Index(1), bold: true, ..Style::PLAIN });
        let b = s.cell(1, 0).style;
        assert!(b.inverse && b.bg == Colour::Index(2));
        assert_eq!(s.cell(2, 0).style, Style::PLAIN);
        assert_eq!(s.cell(3, 0).style.fg, Colour::Index(200));
        let s = screen(10, 1, "\x1b[38;2;1;2;3;48;2;250;251;252ma\x1b[38:2::9:8:7mb\x1b[38:5:33mc");
        assert_eq!((s.cell(0, 0).style.fg, s.cell(0, 0).style.bg), (Colour::Rgb(1, 2, 3), Colour::Rgb(250, 251, 252)));
        assert_eq!(s.cell(1, 0).style.fg, Colour::Rgb(9, 8, 7));
        assert_eq!(s.cell(2, 0).style.fg, Colour::Index(33));
        let s = screen(10, 1, "\x1b[2;3;4;8;9ma\x1b[22;23;24;28;29mb");
        let a = s.cell(0, 0).style;
        assert!(a.dim && a.italic && a.underline && a.hidden && a.strike);
        assert_eq!(s.cell(1, 0).style, Style::PLAIN);
        assert_eq!(xterm_colour(16), Some((0, 0, 0)));
        assert_eq!(xterm_colour(196), Some((255, 0, 0)));
        assert_eq!(xterm_colour(244), Some((128, 128, 128)));
        assert_eq!(xterm_colour(7), None);
    }

    #[test]
    fn replies() {
        let mut s = screen(10, 2, "ab\x1b[6n\x1b[5n");
        assert_eq!(s.take_replies(), b"\x1b[1;3R\x1b[0n");
        // Claude Code's start-up probes: OSC 11, Kitty keyboard (no
        // answer), DA1.
        let mut s = Screen::new(10, 2);
        s.set_colours((0xd5, 0xd9, 0xe2), (0x16, 0x19, 0x21));
        s.feed(b"\x1b]11;?\x07\x1b[?u\x1b[c");
        assert_eq!(s.take_replies(), b"\x1b]11;rgb:1616/1919/2121\x1b\\\x1b[?62;22c");
        s.feed(b"\x1b[>c\x1b[>0q");
        let r = String::from_utf8(s.take_replies()).expect("text");
        assert!(r.starts_with("\x1b[>1;10;0c\x1bP>|sovereign-terminal "), "{r:?}");
        // DECRQM: set, reset, unknown.
        s.feed(b"\x1b[?2004h\x1b[?2004$p\x1b[?2026$p\x1b[?9999$p");
        assert_eq!(s.take_replies(), b"\x1b[?2004;1$y\x1b[?2026;2$y\x1b[?9999;0$y");
        // `CSI < u` (pop a Kitty keyboard mode) is not a cursor restore.
        let s = screen(10, 2, "\x1b[2;5H\x1b[<u");
        assert_eq!(s.cursor(), (4, 1));
    }

    #[test]
    fn hyperlinks() {
        let url = "https://example.com/a?b=c";
        let mut s = screen(
            30,
            3,
            &format!(
                "go \x1b]8;id=1;{url}\x1b\\h\x1b[1mere\x1b[0m\x1b]8;;\x1b\\ ok\r\n\x1b]8;;HTTP://x.org/\x07wide\u{4e16}\x1b]8;;\x07"
            ),
        );
        assert_eq!(s.row_text(0), "go here ok");
        assert_eq!(s.link_at(2, 0), None);
        for x in 3..7 {
            assert_eq!(s.link_at(x, 0), Some(url), "SGR does not end a link (x {x})");
        }
        assert_eq!(s.link_at(7, 0), None);
        // A wide character's both halves; a link printed twice is kept once.
        assert_eq!(s.link_at(5, 1), Some("HTTP://x.org/"));
        s.feed(format!("\x1b]8;;{url}\x07again\x1b]8;;\x07").as_bytes());
        assert_eq!(s.cell(10, 1).link, s.cell(3, 0).link);
        // Not a web address, too long, or with a space: plain text.
        for bad in
            ["file:///etc/passwd", "javascript:alert(1)", "https://a b", &format!("https://{}", "a".repeat(MAX_LINK))]
        {
            let mut t = screen(10, 1, &format!("\x1b]8;;{bad}\x07x"));
            assert_eq!(t.link_at(0, 0), None, "{bad}");
            t.feed(b"\x1b]8;;\x07");
        }
        // At most MAX_LINKS distinct addresses; the rest print plain. A
        // reset keeps the scrollback's links.
        let mut t = screen(4, 2, "");
        for i in 0..=MAX_LINKS {
            t.feed(format!("\x1b]8;;http://h/{i}\x07x\x1b]8;;\x07\r\n").as_bytes());
        }
        assert_eq!(t.link_at(0, 0), None, "the 257th is plain");
        t.feed(b"\x1bc");
        assert_eq!(t.link(1), Some("http://h/0"));
    }

    #[test]
    fn modes_title_clipboard_and_ignored_strings() {
        let mut s = screen(20, 1, "\x1b]0;first\x07\x1b]2;my title\x1b\\x\x1b(Bz\x1bP+q544e\x1b\\!");
        assert_eq!(s.row_text(0), "xz!", "OSC, DCS and charsets print nothing");
        assert_eq!(s.take_title().as_deref(), Some("my title"));
        assert_eq!(s.take_title(), None);
        s.feed(b"\x1b]52;c;aGVsbG8gY2xpcA==\x07\x1b]52;c;?\x07");
        assert_eq!(s.take_clipboard().as_deref(), Some("hello clip"));
        assert_eq!(s.take_clipboard(), None, "a query neither reads nor sets");
        let s = screen(4, 1, "\x1b[?25l\x1b[?1h\x1b[?1002;1006h\x1b[?1004h\x1b[?2004h\x1b[?2026h\x1b[5 q");
        assert!(!s.cursor_visible());
        let m = s.modes();
        assert!(m.app_cursor && m.sgr_mouse && m.focus && m.bracketed_paste && m.sync);
        assert_eq!(m.mouse, Mouse::Drags);
        assert_eq!(s.cursor_shape(), CursorShape::Bar);
        let s = screen(4, 1, &format!("\x1b[{}m\x1b[99999999;5Hx", "1;".repeat(100)));
        assert_eq!(s.row_text(0), "   x", "huge parameters are capped");
    }

    #[test]
    fn alternate_screen() {
        let mut s = screen(6, 2, "shell\r\n$ \x1b[?1049h\x1b[HTUI");
        assert!(s.alternate());
        assert_eq!((s.row_text(0), s.row_text(1)), ("TUI".into(), "".into()));
        // Scrolling on the alternate screen keeps no history.
        s.feed(b"\r\n1\r\n2\r\n3");
        assert_eq!(s.history_len(), 0);
        s.feed(b"\x1b[?1049l");
        assert!(!s.alternate());
        assert_eq!((s.row_text(0), s.row_text(1), s.cursor()), ("shell".into(), "$".into(), (2, 1)));
        // Entering again starts blank.
        s.feed(b"\x1b[?1049h");
        assert_eq!(s.row_text(0), "");
    }

    #[test]
    fn scrollback_and_the_view() {
        let mut s = Screen::new(5, 2);
        for i in 0..5 {
            s.feed(format!("l{i}\r\n").as_bytes());
        }
        // l0..l3 scrolled off; the screen shows l4 and the empty line.
        assert_eq!(s.history_len(), 4);
        s.take_dirty();
        s.scroll_view(2);
        assert_eq!((s.row_text(0), s.row_text(1)), ("l2".into(), "l3".into()));
        assert!(!s.cursor_visible());
        assert!(s.take_dirty().iter().all(|d| *d));
        s.scroll_view(100);
        assert_eq!((s.view(), s.row_text(0)), (4, "l0".into()));
        s.scroll_view(-3);
        assert_eq!((s.row_text(0), s.row_text(1)), ("l3".into(), "l4".into()));
        // Output snaps back.
        s.feed(b"x");
        assert_eq!((s.view(), s.row_text(1)), (0, "x".into()));
        // ED 3 clears the scrollback.
        s.feed(b"\x1b[3J");
        assert_eq!(s.history_len(), 0);
        // The cap.
        let mut s = Screen::new(2, 1);
        s.feed("\n".repeat(SCROLLBACK + 7).as_bytes());
        assert_eq!(s.history_len(), SCROLLBACK);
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
    fn resizing_reflows_and_keeps_the_text_and_the_cursor_line() {
        let mut s = screen(10, 4, "one\r\ntwo\r\nthree");
        s.take_dirty();
        // Wider and taller, no scrollback: same text from the top-left, all
        // redrawn.
        s.resize(20, 6);
        assert_eq!(s.size(), (20, 6));
        assert_eq!((s.row_text(0), s.row_text(2)), ("one".into(), "three".into()));
        assert_eq!(s.cursor(), (5, 2));
        assert!(s.take_dirty().iter().all(|d| *d));
        // Narrower and shorter than the cursor row: "three" wraps, and the
        // rows above the cursor's go into the scrollback.
        s.resize(3, 2);
        assert_eq!((s.row_text(0), s.row_text(1)), ("thr".into(), "ee".into()));
        assert_eq!(s.cursor(), (2, 1));
        assert_eq!(s.history_len(), 2);
        // Back: the scrollback comes back, "three" is one row again.
        s.resize(20, 6);
        assert_eq!((s.row_text(0), s.row_text(1), s.row_text(2)), ("one".into(), "two".into(), "three".into()));
        assert_eq!((s.cursor(), s.history_len()), ((5, 2), 0));
        // Output scrolls in the whole new screen.
        s.resize(3, 2);
        s.feed(b"\r\nfo");
        assert_eq!((s.row_text(0), s.row_text(1)), ("ee".into(), "fo".into()));
        s.resize(0, 0);
        assert_eq!(s.size(), (1, 1));
    }

    /// What the 9800X3D showed: a drag that shrank the terminal to its
    /// smallest and grew it again left only the prompt on the screen.
    #[test]
    fn a_shrink_and_grow_round_trip_keeps_every_line() {
        let mut out = String::new();
        for i in 0..40 {
            out.push_str(&format!("line {i}: {}\r\n", "x".repeat(i)));
        }
        out.push_str("sovereign:/# ");
        let mut s = screen(120, 36, &out);
        let rows = |s: &Screen| (0..s.size().1).map(|y| s.row_text(y)).collect::<Vec<_>>();
        let (before, kept, cursor) = (rows(&s), s.history_len(), s.cursor());
        assert_eq!(before[34], "line 39: ".to_string() + &"x".repeat(39));
        for (cols, rows_) in [(120, 3), (120, 1), (40, 36), (13, 5), (200, 50)] {
            s.resize(cols, rows_);
            assert_eq!(s.cursor().1, s.size().1.min(s.cursor().1 + 1) - 1, "the cursor in view");
            let (x, y) = s.cursor();
            let prompt: String = (0..x).map(|i| s.cell(i, y).ch).collect();
            assert!("sovereign:/# ".ends_with(prompt.trim_start()), "{cols}x{rows_}: {prompt:?}");
        }
        s.resize(120, 36);
        assert_eq!(rows(&s), before, "every row as it was");
        assert_eq!((s.history_len(), s.cursor()), (kept, cursor));
        // Typing goes on where it was.
        s.feed(b"ls");
        assert_eq!(s.row_text(35), "sovereign:/# ls");
    }

    #[test]
    fn reflow_rewraps_long_and_wide_lines() {
        // 25 characters on 10 columns: three rows, the first two continued.
        let mut s = screen(10, 6, "abcdefghijklmnopqrstuvwxy\r\n\u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}");
        assert_eq!((s.row_text(0), s.row_text(2)), ("abcdefghij".into(), "uvwxy".into()));
        s.resize(30, 6);
        assert_eq!(
            (s.row_text(0), s.row_text(1)),
            ("abcdefghijklmnopqrstuvwxy".into(), "\u{4e16}\u{754c}\u{4e16}\u{754c}\u{4e16}".into())
        );
        assert_eq!(s.cursor(), (10, 1));
        // A wide character that would straddle the edge starts the next row.
        s.resize(5, 10);
        assert_eq!(s.row_text(5), "\u{4e16}\u{754c}");
        assert_eq!(s.row_text(7), "\u{4e16}");
        assert_eq!(s.cursor(), (2, 7));
        // A line ended by the program (CR LF) stays its own line even when
        // it filled the row: here "abcde" then "fghij" on 5 columns.
        let mut s = screen(5, 3, "abcde\r\nfghij");
        s.resize(12, 3);
        assert_eq!((s.row_text(0), s.row_text(1)), ("abcde".into(), "fghij".into()));
        // Deferred wrap survives: the next character goes on the next row.
        let mut s = screen(5, 3, "abcde");
        s.resize(5, 4);
        s.feed(b"f");
        assert_eq!((s.row_text(0), s.row_text(1)), ("abcde".into(), "f".into()));
        // Lines a program erased or rewrote are not joined to the next one.
        let mut s = screen(4, 3, "abcdefgh\x1b[2J\x1b[Hxy\r\nzw");
        s.resize(8, 3);
        assert_eq!((s.row_text(0), s.row_text(1)), ("xy".into(), "zw".into()));
    }

    #[test]
    fn resizing_under_the_alternate_screen_reflows_the_primary_one() {
        let mut s = screen(10, 3, "abcdefghijkl\r\n$ \x1b[?1049h\x1b[Hfull");
        s.resize(20, 3);
        assert_eq!(s.row_text(0), "full", "the alternate screen keeps its text");
        s.feed(b"\x1b[?1049l");
        assert_eq!((s.row_text(0), s.row_text(1)), ("abcdefghijkl".into(), "$".into()));
        assert_eq!(s.cursor(), (2, 1));
    }
}
