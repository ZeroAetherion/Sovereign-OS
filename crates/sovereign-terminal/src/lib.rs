// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-terminal
//!
//! A terminal window: `sovereign-sh` on a pseudo-terminal
//! (`sovereign_sdk::pty`), drawn into a window of the compositor.
//!
//! [`Terminal`] is the whole client as a deterministic state machine, like
//! the desktop shell's: compositor events go in ([`Terminal::handle`]), so
//! does the program's output ([`Terminal::feed`]); requests come out
//! ([`Terminal::take_requests`]), and so do the bytes to type into the pty
//! ([`Terminal::take_input`]: keys, and answers to status requests). The
//! screen itself is [`vt::Screen`].
//!
//! The window is resizable (`sovereign-wire` v3): when the compositor
//! configures a new size (a snap to half the screen, and back), the grid
//! becomes as many cells as fit, the text keeps its place
//! ([`vt::Screen::resize`]), a surface of exactly that size goes out, and
//! [`Terminal::take_resize`] tells the binary to set the pty's size
//! (`TIOCSWINSZ`), which programs read with `stty size`.
//!
//! The binary (`src/main.rs`) runs the program and the loop. When the
//! window closes, Aetherion sends the program no `SIGHUP` (closing a pty
//! master only ends the slave side), so the binary ends the program's
//! whole session itself (`sovereign_sdk::pty::Child::terminate`) and reaps
//! it before it exits; when the program ends, the window closes.

#![forbid(unsafe_code)]

pub mod vt;

use sovereign_gfx::color::{Color, rgb};
use sovereign_gfx::{Damage, Font, Image, Rect};
use sovereign_wire::{Area, Event, KeyState, Request, VERSION, mods};

use crate::vt::{Colour, Screen};

/// The name the terminal gives the compositor.
pub const NAME: &str = "sovereign-terminal";
/// Window title.
pub const TITLE: &str = "Terminal";
/// The terminal's window id (one window per terminal process).
pub const WINDOW: u32 = 1;
/// Columns and rows, when the screen has room.
pub const CELLS: (usize, usize) = (80, 24);
/// The smallest grid the window may be resized to.
pub const MIN_CELLS: (usize, usize) = (20, 5);

/// Default background.
pub const BG: Color = rgb(0x16, 0x19, 0x21);
/// Default text.
pub const FG: Color = rgb(0xd5, 0xd9, 0xe2);
/// The cursor.
pub const CURSOR: Color = rgb(0x4f, 0x8c, 0xff);
/// The 16 colours (`SGR 30..37`, `90..97`).
pub const PALETTE: [Color; 16] = [
    rgb(0x2e, 0x34, 0x40),
    rgb(0xe0, 0x6c, 0x75),
    rgb(0x98, 0xc3, 0x79),
    rgb(0xe5, 0xc0, 0x7b),
    rgb(0x61, 0xaf, 0xef),
    rgb(0xc6, 0x78, 0xdd),
    rgb(0x56, 0xb6, 0xc2),
    rgb(0xd5, 0xd9, 0xe2),
    rgb(0x5c, 0x63, 0x70),
    rgb(0xff, 0x7b, 0x86),
    rgb(0xb5, 0xe8, 0x90),
    rgb(0xff, 0xd8, 0x8a),
    rgb(0x7d, 0xc4, 0xff),
    rgb(0xde, 0x93, 0xf3),
    rgb(0x6c, 0xd3, 0xdf),
    rgb(0xff, 0xff, 0xff),
];

/// Linux key codes the terminal translates.
mod keys {
    pub const ESC: u16 = 1;
    pub const BACKSPACE: u16 = 14;
    pub const TAB: u16 = 15;
    pub const ENTER: u16 = 28;
    pub const KPENTER: u16 = 96;
    pub const SPACE: u16 = 57;
    pub const LEFTBRACE: u16 = 26;
    pub const RIGHTBRACE: u16 = 27;
    pub const BACKSLASH: u16 = 43;
    pub const HOME: u16 = 102;
    pub const UP: u16 = 103;
    pub const PAGEUP: u16 = 104;
    pub const LEFT: u16 = 105;
    pub const RIGHT: u16 = 106;
    pub const END: u16 = 107;
    pub const DOWN: u16 = 108;
    pub const PAGEDOWN: u16 = 109;
    pub const INSERT: u16 = 110;
    pub const DELETE: u16 = 111;
    /// `(code, letter)` of A..Z.
    pub const LETTERS: [(u16, u8); 26] = [
        (30, b'a'),
        (48, b'b'),
        (46, b'c'),
        (32, b'd'),
        (18, b'e'),
        (33, b'f'),
        (34, b'g'),
        (35, b'h'),
        (23, b'i'),
        (36, b'j'),
        (37, b'k'),
        (38, b'l'),
        (50, b'm'),
        (49, b'n'),
        (24, b'o'),
        (25, b'p'),
        (16, b'q'),
        (19, b'r'),
        (31, b's'),
        (20, b't'),
        (22, b'u'),
        (47, b'v'),
        (17, b'w'),
        (45, b'x'),
        (21, b'y'),
        (44, b'z'),
    ];
}

/// What a key types into the terminal: `Enter` is `CR` (the line
/// discipline's `ICRNL` makes it `NL`), `Backspace` is `DEL` (`VERASE`),
/// arrows and the editing keys are xterm sequences, `Ctrl` with a letter is
/// that control character (`^C` interrupts, `^D` ends input, `^U` erases
/// the line). Keys the compositor keeps (Alt+Tab, ...) never arrive.
pub fn key_bytes(code: u16, modifiers: u8, ch: Option<char>) -> Vec<u8> {
    let seq: &[u8] = match code {
        keys::ENTER | keys::KPENTER => b"\r",
        keys::BACKSPACE => b"\x7f",
        keys::TAB => b"\t",
        keys::ESC => b"\x1b",
        keys::UP => b"\x1b[A",
        keys::DOWN => b"\x1b[B",
        keys::RIGHT => b"\x1b[C",
        keys::LEFT => b"\x1b[D",
        keys::HOME => b"\x1b[H",
        keys::END => b"\x1b[F",
        keys::INSERT => b"\x1b[2~",
        keys::DELETE => b"\x1b[3~",
        keys::PAGEUP => b"\x1b[5~",
        keys::PAGEDOWN => b"\x1b[6~",
        _ => b"",
    };
    if !seq.is_empty() {
        return seq.to_vec();
    }
    if modifiers & mods::CTRL != 0 {
        if let Some(&(_, l)) = keys::LETTERS.iter().find(|(c, _)| *c == code) {
            return vec![l - b'a' + 1];
        }
        return match code {
            keys::SPACE => vec![0],
            keys::LEFTBRACE => vec![0x1b],
            keys::BACKSLASH => vec![0x1c],
            keys::RIGHTBRACE => vec![0x1d],
            _ => Vec::new(),
        };
    }
    ch.map(|c| c.to_string().into_bytes()).unwrap_or_default()
}

/// Sizes for a screen: the compositor's font rule.
#[derive(Clone, Copy, Debug)]
struct Metrics {
    font: &'static Font,
    fw: i32,
    fh: i32,
    pad: i32,
    cols: usize,
    rows: usize,
}

impl Metrics {
    /// The window size for a `cols` x `rows` grid.
    const fn window_size(&self, cols: usize, rows: usize) -> (u32, u32) {
        ((cols as i32 * self.fw + 2 * self.pad) as u32, (rows as i32 * self.fh + 2 * self.pad) as u32)
    }
}

/// The terminal's state.
pub struct Terminal {
    m: Option<Metrics>,
    screen: Screen,
    image: Option<Image>,
    damage: Option<Damage>,
    /// A commit is out and not yet answered with `Done`.
    waiting: bool,
    focused: bool,
    /// Where the cursor was last painted, if it was.
    painted_cursor: Option<(usize, usize)>,
    serial: u32,
    out: Vec<Request>,
    input: Vec<u8>,
    log: Vec<String>,
    closed: bool,
    /// A new size for the pty, not yet taken.
    resized: Option<(u16, u16, u16, u16)>,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Terminal({:?})", self.screen.size())
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new()
    }
}

impl Terminal {
    /// A terminal about to say hello.
    pub fn new() -> Self {
        Self {
            m: None,
            screen: Screen::new(1, 1),
            image: None,
            damage: None,
            waiting: false,
            focused: false,
            painted_cursor: None,
            serial: 0,
            out: vec![Request::Hello { version: VERSION, name: NAME.into() }],
            input: Vec::new(),
            log: Vec::new(),
            closed: false,
            resized: None,
        }
    }

    /// `(columns, rows, width, height)` once connected: the grid and the
    /// pixels it covers.
    pub fn size(&self) -> Option<(u16, u16, u16, u16)> {
        let m = self.m?;
        let px = |n: usize, cell: i32| u16::try_from(n as i32 * cell).unwrap_or(u16::MAX);
        Some((m.cols as u16, m.rows as u16, px(m.cols, m.fw), px(m.rows, m.fh)))
    }

    /// The grid's new size after a resize (as [`Terminal::size`]), once:
    /// the binary sets the pty's size from it.
    pub fn take_resize(&mut self) -> Option<(u16, u16, u16, u16)> {
        self.resized.take()
    }

    /// The screen.
    pub const fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Whether the user closed the window.
    pub const fn closed(&self) -> bool {
        self.closed
    }

    /// The window's pixels.
    pub fn image(&self, id: u32) -> Option<&Image> {
        (id == WINDOW).then_some(self.image.as_ref()).flatten()
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// Bytes to write to the pty master: typed keys and status answers.
    pub fn take_input(&mut self) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.input);
        out.extend(self.screen.take_replies());
        out
    }

    /// The program's output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.screen.feed(bytes);
    }

    /// Close the window (the program ended).
    pub fn close(&mut self) {
        if self.image.take().is_some() {
            self.out.push(Request::Destroy { id: WINDOW });
        }
    }

    /// Requests to send, in order (see `sovereign_client::Connection::send`).
    pub fn take_requests(&mut self) -> Vec<Request> {
        self.repaint();
        let mut out = std::mem::take(&mut self.out);
        if !self.waiting
            && let Some(d) = self.damage.as_mut().filter(|d| !d.is_empty())
        {
            self.serial = self.serial.wrapping_add(1);
            let damage =
                d.take().into_iter().map(|r| Area::new(r.x as u32, r.y as u32, r.w as u32, r.h as u32)).collect();
            out.push(Request::Commit { id: WINDOW, serial: self.serial, damage });
            self.waiting = true;
        }
        out
    }

    /// Apply one event from the compositor. `Err`: stop (refused).
    pub fn handle(&mut self, ev: Event) -> Result<(), String> {
        match ev {
            Event::Welcome { version, width, height } => {
                if version != VERSION {
                    return Err(format!("compositor speaks protocol {version}, the terminal {VERSION}"));
                }
                if self.m.is_none() {
                    self.open(width, height);
                }
            }
            Event::Focus { id: WINDOW, focused } => {
                self.focused = focused;
                self.painted_cursor = None;
            }
            Event::Key { id: WINDOW, code, state, mods, ch } => {
                if state != KeyState::Released {
                    self.input.extend(key_bytes(code, mods, ch));
                }
            }
            Event::Closed { id: WINDOW } => {
                self.closed = true;
                self.image = None;
            }
            Event::Done { id: WINDOW, .. } => self.waiting = false,
            Event::Configure { id: WINDOW, width, height, .. } => self.configure(width, height),
            Event::Error { message } => return Err(format!("the compositor refused the terminal: {message}")),
            _ => {}
        }
        Ok(())
    }

    fn open(&mut self, width: u32, height: u32) {
        let font = Font::for_screen(height);
        let (fw, fh) = (font.width as i32, font.height as i32);
        let pad = (fw / 2).max(2);
        // Room for the frame, title bar and the compositor's bar.
        let cols = CELLS.0.min(((width as i32 - 8 * fw) / fw).max(20) as usize);
        let rows = CELLS.1.min(((height as i32 - 8 * fh) / fh).max(5) as usize);
        let m = Metrics { font, fw, fh, pad, cols, rows };
        self.m = Some(m);
        let (w, h) = m.window_size(cols, rows);
        self.screen = Screen::new(cols, rows);
        self.image = Some(Image::new(w, h, BG));
        let mut damage = Damage::new(w, h);
        damage.add_screen();
        self.damage = Some(damage);
        self.log.push(format!("connected: {width}x{height}, {cols}x{rows} cells, font {}", font.name));
        self.out.push(Request::CreateWindow { id: WINDOW, title: TITLE.into(), width: w, height: h });
        let (min_w, min_h) = m.window_size(MIN_CELLS.0.min(cols), MIN_CELLS.1.min(rows));
        self.out.push(Request::Resizable { id: WINDOW, min_width: min_w, min_height: min_h });
        self.out.push(Request::Attach { id: WINDOW, width: w, height: h, stride: w });
    }

    /// The compositor asks for a `width` x `height` window: as many cells
    /// as fit, the rest is padding.
    fn configure(&mut self, width: u32, height: u32) {
        let Some(m) = self.m.as_mut() else { return };
        if self.image.is_none() {
            return;
        }
        let cells = |px: u32, cell: i32| ((px as i32 - 2 * m.pad) / cell).max(1) as usize;
        (m.cols, m.rows) = (cells(width, m.fw), cells(height, m.fh));
        let (cols, rows) = (m.cols, m.rows);
        self.screen.resize(cols, rows);
        self.image = Some(Image::new(width, height, BG));
        let mut damage = Damage::new(width, height);
        damage.add_screen();
        self.damage = Some(damage);
        self.painted_cursor = None;
        self.out.push(Request::Attach { id: WINDOW, width, height, stride: width });
        self.resized = self.size();
        self.log.push(format!("resized to {cols}x{rows} cells"));
    }

    /// Paint the rows that changed (and where the cursor was and is).
    fn repaint(&mut self) {
        let Some(m) = self.m else { return };
        let mut rows = self.screen.take_dirty();
        let cursor = self.screen.cursor_visible().then(|| self.screen.cursor());
        if cursor != self.painted_cursor {
            for (_, y) in [cursor, self.painted_cursor].into_iter().flatten() {
                if let Some(r) = rows.get_mut(y) {
                    *r = true;
                }
            }
            self.painted_cursor = cursor;
        }
        let (Some(img), Some(damage)) = (self.image.as_mut(), self.damage.as_mut()) else { return };
        for (y, _) in rows.iter().enumerate().filter(|(_, d)| **d) {
            let r = paint_row(&m, &self.screen, img, y, cursor, self.focused);
            damage.add(r);
        }
    }
}

fn colour(c: Colour, default: Color, bold: bool) -> Color {
    match c {
        Colour::Default => default,
        Colour::Index(i) => {
            let i = if bold && i < 8 { i + 8 } else { i };
            PALETTE[usize::from(i & 15)]
        }
    }
}

/// Paint row `y` of `screen` into `img`; returns the area painted.
fn paint_row(
    m: &Metrics,
    screen: &Screen,
    img: &mut Image,
    y: usize,
    cursor: Option<(usize, usize)>,
    focused: bool,
) -> Rect {
    let mut c = img.canvas();
    let row = Rect::new(m.pad, m.pad + y as i32 * m.fh, m.cols as i32 * m.fw, m.fh);
    for x in 0..m.cols {
        let cell = screen.cell(x, y);
        let (mut fg, mut bg) = (colour(cell.style.fg, FG, cell.style.bold), colour(cell.style.bg, BG, false));
        if cell.style.inverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        let r = Rect::new(row.x + x as i32 * m.fw, row.y, m.fw, m.fh);
        let here = cursor == Some((x, y));
        if here && focused {
            (fg, bg) = (BG, CURSOR);
        }
        c.fill(r, bg);
        if here && !focused {
            c.outline(r, 1, CURSOR);
        }
        if cell.ch != ' ' {
            let ch = if m.font.has(cell.ch) { cell.ch } else { '?' };
            c.glyph(m.font, r.x, r.y, ch, fg);
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> Terminal {
        let mut t = Terminal::new();
        assert_eq!(t.take_requests(), [Request::Hello { version: VERSION, name: NAME.into() }]);
        t.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        t
    }

    #[test]
    fn opens_an_80x24_window() {
        let mut t = connected();
        assert_eq!(t.size(), Some((80, 24, 640, 384)));
        let r = t.take_requests();
        // 80x24 cells of 8x16 plus 4 pixels of padding each side.
        assert_eq!(r[0], Request::CreateWindow { id: WINDOW, title: TITLE.into(), width: 648, height: 392 });
        assert_eq!(r[1], Request::Resizable { id: WINDOW, min_width: 168, min_height: 88 });
        assert_eq!(r[2], Request::Attach { id: WINDOW, width: 648, height: 392, stride: 648 });
        assert!(matches!(r[3], Request::Commit { id: WINDOW, serial: 1, .. }));
        assert_eq!(t.take_log(), ["connected: 1280x800, 80x24 cells, font Spleen 8x16"]);
        // A small screen gets fewer cells.
        let mut t = Terminal::new();
        t.handle(Event::Welcome { version: VERSION, width: 640, height: 480 }).expect("welcome");
        assert_eq!(t.size().map(|s| (s.0, s.1)), Some((72, 22)));
    }

    #[test]
    fn output_is_drawn_and_committed_after_done() {
        let mut t = connected();
        t.take_requests();
        t.handle(Event::Focus { id: WINDOW, focused: true }).expect("focus");
        t.feed(b"\x1b[31mred\x1b[0m ok");
        assert!(t.take_requests().is_empty(), "waiting for Done");
        t.handle(Event::Done { id: WINDOW, serial: 1 }).expect("done");
        let r = t.take_requests();
        assert!(matches!(&r[..], [Request::Commit { id: WINDOW, serial: 2, damage }] if !damage.is_empty()));
        let img = t.image(WINDOW).expect("image");
        let row0 = Rect::new(4, 4, 6 * 8, 16);
        let has = |c: Color, r: Rect| {
            (r.y..r.bottom()).any(|y| (r.x..r.right()).any(|x| img.pixel(x as u32, y as u32) == Some(c)))
        };
        assert!(has(PALETTE[1], Rect::new(4, 4, 24, 16)), "red text");
        assert!(has(FG, row0.offset(32, 0)), "default text");
        // The focused cursor is a block after "red ok".
        assert_eq!(img.pixel(4 + 6 * 8 + 1, 4 + 1), Some(CURSOR));
        assert_eq!(t.screen().row_text(0), "red ok");
    }

    #[test]
    fn keys_become_bytes() {
        let mut t = connected();
        let key = |t: &mut Terminal, code, mods, ch| {
            t.handle(Event::Key { id: WINDOW, code, state: KeyState::Pressed, mods, ch }).expect("key")
        };
        key(&mut t, 35, mods::SHIFT, Some('H'));
        key(&mut t, 23, 0, Some('i'));
        key(&mut t, keys::ENTER, 0, None);
        key(&mut t, keys::BACKSPACE, 0, None);
        key(&mut t, 46, mods::CTRL, None);
        key(&mut t, 32, mods::CTRL, None);
        key(&mut t, keys::UP, 0, None);
        t.handle(Event::Key { id: WINDOW, code: 23, state: KeyState::Released, mods: 0, ch: None }).expect("key");
        t.handle(Event::Key { id: 9, code: 23, state: KeyState::Pressed, mods: 0, ch: Some('x') }).expect("key");
        assert_eq!(t.take_input(), b"Hi\r\x7f\x03\x04\x1b[A");
        // Status requests are answered.
        t.feed(b"ab\x1b[6n");
        assert_eq!(t.take_input(), b"\x1b[1;3R");
        assert_eq!(key_bytes(keys::DELETE, 0, None), b"\x1b[3~");
        assert_eq!(key_bytes(3, 0, Some('\u{e9}')), "\u{e9}".as_bytes());
        assert!(key_bytes(59, mods::CTRL, None).is_empty(), "Ctrl+F1 types nothing");
    }

    #[test]
    fn closing() {
        let mut t = connected();
        t.take_requests();
        t.handle(Event::Closed { id: WINDOW }).expect("closed");
        assert!(t.closed());
        assert!(t.image(WINDOW).is_none());
        t.close();
        assert!(t.take_requests().is_empty(), "no Destroy for a window the user closed");
        let mut t = connected();
        t.take_requests();
        t.close();
        assert_eq!(t.take_requests(), [Request::Destroy { id: WINDOW }]);
        assert!(t.handle(Event::Error { message: "no".into() }).is_err());
    }

    #[test]
    fn configure_resizes_the_grid() {
        let mut t = connected();
        t.take_requests();
        t.take_log();
        t.feed(b"hello");
        // A configure while a commit is in flight: the new surface goes out
        // at once, its commit after Done.
        t.handle(Event::Configure { id: WINDOW, serial: 1, width: 636, height: 760 }).expect("configure");
        assert_eq!(t.screen().size(), (78, 47));
        assert_eq!(t.take_resize(), Some((78, 47, 624, 752)));
        assert_eq!(t.take_resize(), None, "once");
        assert_eq!(t.take_log(), ["resized to 78x47 cells"]);
        assert_eq!(t.take_requests(), [Request::Attach { id: WINDOW, width: 636, height: 760, stride: 636 }]);
        t.handle(Event::Done { id: WINDOW, serial: 1 }).expect("done");
        let r = t.take_requests();
        assert!(matches!(&r[..], [Request::Commit { id: WINDOW, serial: 2, .. }]));
        let img = t.image(WINDOW).expect("image");
        assert_eq!((img.width(), img.height()), (636, 760));
        assert_eq!(t.screen().row_text(0), "hello", "the text keeps its place");
        // Configures for other windows, or after the window closed, change nothing.
        t.handle(Event::Configure { id: 9, serial: 2, width: 100, height: 100 }).expect("other");
        t.handle(Event::Closed { id: WINDOW }).expect("closed");
        t.handle(Event::Configure { id: WINDOW, serial: 3, width: 100, height: 100 }).expect("late");
        assert!(t.take_requests().is_empty() && t.take_resize().is_none());
    }
}
