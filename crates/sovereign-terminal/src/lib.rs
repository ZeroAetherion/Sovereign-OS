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
//! The clipboard (`sovereign-wire` v4): dragging with the left button
//! selects text (when the program has not asked for mouse reports) and
//! Ctrl+Shift+C copies it; Ctrl+Shift+V or Shift+Insert asks the
//! compositor for the clipboard and types it, between bracketed-paste
//! markers when the program asked for them; a program's OSC 52 sets the
//! clipboard (the compositor takes it only while the window has the
//! keyboard).
//!
//! Hyperlinks: a click (the left button pressed and released on the same
//! cell, no drag) on a cell a program printed inside an `OSC 8` link
//! ([`vt::Screen::link_at`]) hands its address to the binary
//! ([`Terminal::take_links`]), which opens it with `xdg-open`, the same
//! path a program's own `xdg-open` takes (the shell's
//! `app.session.open_url`, then Sovereign Browser), as kitty does. Not
//! Ctrl+click: the compositor tells clients of no modifier on its own and
//! pointer events carry none. A program that asked for mouse reports gets
//! its clicks instead.
//!
//! The binary (`src/main.rs`) runs the program and the loop. When the
//! window closes, Aetherion sends the program no `SIGHUP` (closing a pty
//! master only ends the slave side), so the binary ends the program's
//! whole session itself (`sovereign_sdk::pty::Child::terminate`) and reaps
//! it before it exits; when the program ends, the window closes.

#![forbid(unsafe_code)]

pub mod vt;

use sovereign_gfx::color::{Color, lerp, rgb, rgb24};
use sovereign_gfx::{Damage, Font, Image, Rect, symbol};
use sovereign_wire::{Area, Assembly, Event, KeyState, PointerButton, Request, VERSION, clipboard_chunks, mods};

use crate::vt::{Cell, Colour, CursorShape, Screen};

/// The name the terminal gives the compositor.
pub const NAME: &str = "sovereign-terminal";
/// Window title.
pub const TITLE: &str = "Terminal";
/// The terminal's window id (one window per terminal process).
pub const WINDOW: u32 = 1;
/// Columns and rows of a new window, when the screen has room (full-screen
/// programs such as Claude Code want more than 80x24).
pub const CELLS: (usize, usize) = (120, 36);
/// The longest a program may hold repaints with synchronized output
/// (`?2026`).
pub const SYNC_HOLD: std::time::Duration = std::time::Duration::from_millis(150);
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
    pub const F1: u16 = 59;
    pub const F4: u16 = 62;
    pub const F5: u16 = 63;
    pub const F10: u16 = 68;
    pub const F11: u16 = 87;
    pub const F12: u16 = 88;
    pub const C: u16 = 46;
    pub const V: u16 = 47;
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

/// What a key types into the terminal, as xterm sends it.
///
/// - `Enter` is `CR` (the line discipline's `ICRNL` makes it `NL`);
///   Alt+Enter and Shift+Enter are `ESC CR` (a newline inside Claude
///   Code's prompt); `Backspace` is `DEL` (`VERASE`), Ctrl+Backspace `BS`.
/// - Arrows, Home and End are `CSI A`... (`SS3 A`... in application cursor
///   mode, `app_cursor`); with Shift, Alt or Ctrl they carry xterm's
///   modifier parameter (`CSI 1 ; 5 C` for Ctrl+Right). Insert, Delete,
///   PgUp, PgDn and F5-F12 are `CSI n ~`, F1-F4 `SS3 P`..`S`, Shift+Tab
///   `CSI Z`.
/// - Ctrl with a letter is that control character (`^C` interrupts, `^D`
///   ends input); Alt with a key is `ESC` and the key.
///
/// Keys the compositor keeps (Alt+Tab, ...) never arrive.
pub fn key_bytes(code: u16, modifiers: u8, ch: Option<char>, app_cursor: bool) -> Vec<u8> {
    let shift = modifiers & mods::SHIFT != 0;
    let alt = modifiers & mods::ALT != 0;
    let ctrl = modifiers & mods::CTRL != 0;
    // xterm's modifier parameter: 1 + Shift + 2 Alt + 4 Ctrl.
    let m = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let letter = |f: u8| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{m}{}", char::from(f)).into_bytes()
        } else if app_cursor || (b'P'..=b'S').contains(&f) {
            // F1-F4 are always SS3; the cursor keys are in DECCKM.
            vec![0x1b, b'O', f]
        } else {
            vec![0x1b, b'[', f]
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if m > 1 { format!("\x1b[{n};{m}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() }
    };
    let esc = |mut v: Vec<u8>| -> Vec<u8> {
        if alt {
            v.insert(0, 0x1b);
        }
        v
    };
    match code {
        keys::ENTER | keys::KPENTER if alt || shift => b"\x1b\r".to_vec(),
        keys::ENTER | keys::KPENTER => b"\r".to_vec(),
        keys::BACKSPACE if ctrl => esc(vec![0x08]),
        keys::BACKSPACE => esc(vec![0x7f]),
        keys::TAB if shift => b"\x1b[Z".to_vec(),
        keys::TAB => esc(b"\t".to_vec()),
        keys::ESC => esc(vec![0x1b]),
        keys::UP => letter(b'A'),
        keys::DOWN => letter(b'B'),
        keys::RIGHT => letter(b'C'),
        keys::LEFT => letter(b'D'),
        keys::HOME => letter(b'H'),
        keys::END => letter(b'F'),
        keys::INSERT => tilde(2),
        keys::DELETE => tilde(3),
        keys::PAGEUP => tilde(5),
        keys::PAGEDOWN => tilde(6),
        keys::F1..=keys::F4 => letter(b'P' + (code - keys::F1) as u8),
        keys::F5..=keys::F10 => tilde([15, 17, 18, 19, 20, 21][usize::from(code - keys::F5)]),
        keys::F11 => tilde(23),
        keys::F12 => tilde(24),
        _ if ctrl => {
            let c = if let Some(&(_, l)) = keys::LETTERS.iter().find(|(c, _)| *c == code) {
                l - b'a' + 1
            } else {
                match code {
                    keys::SPACE => 0,
                    keys::LEFTBRACE => 0x1b,
                    keys::BACKSLASH => 0x1c,
                    keys::RIGHTBRACE => 0x1d,
                    _ => return Vec::new(),
                }
            };
            esc(vec![c])
        }
        _ => ch.map(|c| esc(c.to_string().into_bytes())).unwrap_or_default(),
    }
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
    /// The title last sent.
    title: String,
    /// Since when synchronized output has held repaints.
    sync_since: Option<std::time::Instant>,
    /// Where the left button went down to select, and the selection.
    anchor: Option<(usize, usize)>,
    selection: Option<Selection>,
    /// A paste arriving, and the serial of the one asked for last.
    paste: Assembly,
    paste_serial: u32,
    /// Links clicked, for the binary to open.
    links: Vec<String>,
}

/// Selected text: from `anchor` to `head`, `(line, column)` as
/// [`Screen::view_top`] counts lines, on one screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    anchor: (usize, usize),
    head: (usize, usize),
    alternate: bool,
}

impl Selection {
    /// Its first and last cell.
    fn ends(self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }

    /// The columns `[from, to)` it covers on `line` (`cols` wide).
    fn columns(self, line: usize, cols: usize) -> Option<(usize, usize)> {
        let (a, b) = self.ends();
        if !(a.0..=b.0).contains(&line) {
            return None;
        }
        Some((if line == a.0 { a.1 } else { 0 }, if line == b.0 { b.1 + 1 } else { cols }))
    }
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
            title: TITLE.into(),
            sync_since: None,
            anchor: None,
            selection: None,
            paste: Assembly::new(),
            paste_serial: 0,
            links: Vec::new(),
        }
    }

    /// `(columns, rows, width, height)` once connected: the grid and the
    /// pixels it covers.
    pub fn size(&self) -> Option<(u16, u16, u16, u16)> {
        let m = self.m?;
        let px = |n: usize, cell: i32| u16::try_from(n as i32 * cell).unwrap_or(u16::MAX);
        Some((m.cols as u16, m.rows as u16, px(m.cols, m.fw), px(m.rows, m.fh)))
    }

    /// The pixels of cell `(col, row)` in the window's content: `(x, y,
    /// width, height)`.
    pub fn cell_rect(&self, col: usize, row: usize) -> Option<(i32, i32, i32, i32)> {
        let m = self.m?;
        (col < m.cols && row < m.rows).then(|| (m.pad + col as i32 * m.fw, m.pad + row as i32 * m.fh, m.fw, m.fh))
    }

    /// The grid's new size after a resize (as [`Terminal::size`]), once:
    /// the binary sets the pty's size from it.
    pub fn take_resize(&mut self) -> Option<(u16, u16, u16, u16)> {
        self.resized.take()
    }

    /// Addresses of `OSC 8` links clicked since the last call, for
    /// the binary to open.
    pub fn take_links(&mut self) -> Vec<String> {
        std::mem::take(&mut self.links)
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
        // OSC 52 from the program.
        if let Some(text) = self.screen.take_clipboard()
            && self.image.is_some()
            && let Some(chunks) = clipboard_chunks(WINDOW, &text)
        {
            self.out.extend(chunks);
        }
        self.repaint();
        if let Some(title) = self.screen.take_title() {
            let title = if title.is_empty() { TITLE.to_string() } else { title };
            if title != self.title && self.image.is_some() {
                self.out.push(Request::SetTitle { id: WINDOW, title: title.clone() });
                self.title = title;
            }
        }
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
                if self.screen.modes().focus {
                    self.input.extend_from_slice(if focused { b"\x1b[I" } else { b"\x1b[O" });
                }
            }
            Event::Key { id: WINDOW, code, state, mods, ch } => {
                if state == KeyState::Released {
                    return Ok(());
                }
                let page = self.m.map_or(1, |m| m.rows.saturating_sub(1).max(1)) as isize;
                let ctrl_shift = mods & (mods::CTRL | mods::SHIFT | mods::ALT) == mods::CTRL | mods::SHIFT;
                match code {
                    keys::C if ctrl_shift => self.copy(),
                    keys::V if ctrl_shift => self.request_paste(),
                    keys::INSERT if mods & (mods::CTRL | mods::SHIFT | mods::ALT) == mods::SHIFT => {
                        self.request_paste();
                    }
                    // Shift+PgUp/PgDn browse the scrollback.
                    keys::PAGEUP | keys::PAGEDOWN if mods & mods::SHIFT != 0 && !self.screen.alternate() => {
                        self.screen.scroll_view(if code == keys::PAGEUP { page } else { -page });
                    }
                    _ => {
                        let bytes = key_bytes(code, mods, ch, self.screen.modes().app_cursor);
                        if !bytes.is_empty() {
                            self.screen.scroll_view(-(self.screen.view() as isize));
                            self.input.extend(bytes);
                        }
                    }
                }
            }
            Event::Scroll { id: WINDOW, x, y, delta } => self.wheel(x, y, delta),
            Event::Button { id: WINDOW, x, y, button, pressed } => self.button(x, y, button, pressed),
            Event::Motion { id: WINDOW, x, y, buttons } => self.motion(x, y, buttons),
            Event::Paste { id: WINDOW, serial, total, offset, bytes } if serial == self.paste_serial => {
                match self.paste.push(total, offset, &bytes) {
                    Ok(Some(text)) => self.type_paste(&text),
                    Ok(None) => {}
                    Err(e) => self.log.push(format!("paste: {e}")),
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

    /// The cell under content pixel `(x, y)`, as `(line, column)`.
    fn cell_at(&self, x: u32, y: u32) -> Option<(usize, usize)> {
        let m = self.m?;
        let col = (((x as i32 - m.pad).max(0) / m.fw) as usize).min(m.cols - 1);
        let row = (((y as i32 - m.pad).max(0) / m.fh) as usize).min(m.rows - 1);
        Some((self.screen.view_top() + row, col))
    }

    /// Whether pointer events go to the program (it asked for SGR mouse
    /// reports).
    fn reporting(&self) -> bool {
        let modes = self.screen.modes();
        modes.mouse != vt::Mouse::Off && modes.sgr_mouse
    }

    /// An SGR mouse report: `code`, the cell under `(x, y)`, press or not.
    fn report(&mut self, code: u8, x: u32, y: u32, press: bool) {
        let Some(m) = self.m else { return };
        let col = (((x as i32 - m.pad).max(0) / m.fw) as usize).min(m.cols - 1) + 1;
        let row = (((y as i32 - m.pad).max(0) / m.fh) as usize).min(m.rows - 1) + 1;
        let end = if press { 'M' } else { 'm' };
        self.input.extend_from_slice(format!("\x1b[<{code};{col};{row}{end}").as_bytes());
    }

    fn button(&mut self, x: u32, y: u32, button: PointerButton, pressed: bool) {
        if self.reporting() {
            let code = match button {
                PointerButton::Left => 0,
                PointerButton::Middle => 1,
                PointerButton::Right => 2,
            };
            self.report(code, x, y, pressed);
            return;
        }
        if button != PointerButton::Left {
            return;
        }
        if pressed {
            self.anchor = self.cell_at(x, y);
            if self.selection.take().is_some() {
                self.screen.redraw();
            }
        } else {
            // Released where it went down, nothing selected: a click, which
            // opens the link under it.
            let click = self.anchor.is_some() && self.anchor == self.cell_at(x, y) && self.selection.is_none();
            self.anchor = None;
            if let (true, Some(m)) = (click, self.m) {
                let col = (((x as i32 - m.pad).max(0) / m.fw) as usize).min(m.cols - 1);
                let row = (((y as i32 - m.pad).max(0) / m.fh) as usize).min(m.rows - 1);
                if let Some(url) = self.screen.link_at(col, row) {
                    let shown = url.split(['?', '#']).next().unwrap_or(url);
                    self.log.push(format!("click on a link: opening {shown}"));
                    self.links.push(url.to_string());
                }
            }
        }
    }

    fn motion(&mut self, x: u32, y: u32, buttons: u8) {
        if self.reporting() {
            let mouse = self.screen.modes().mouse;
            let held = [PointerButton::Left, PointerButton::Middle, PointerButton::Right]
                .into_iter()
                .position(|b| buttons & b.bit() != 0);
            match (mouse, held) {
                (vt::Mouse::Drags | vt::Mouse::All, Some(b)) => self.report(32 + b as u8, x, y, true),
                (vt::Mouse::All, None) => self.report(35, x, y, true),
                _ => {}
            }
            return;
        }
        let (Some(anchor), true) = (self.anchor, buttons & PointerButton::Left.bit() != 0) else { return };
        let Some(head) = self.cell_at(x, y) else { return };
        let sel = (head != anchor).then_some(Selection { anchor, head, alternate: self.screen.alternate() });
        if sel != self.selection {
            self.selection = sel;
            self.screen.redraw();
        }
    }

    /// The selection's text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection.filter(|s| s.alternate == self.screen.alternate())?;
        let (a, b) = sel.ends();
        Some(self.screen.text_between(a, b))
    }

    /// Ctrl+Shift+C: the selection becomes the clipboard.
    fn copy(&mut self) {
        let Some(text) = self.selected_text().filter(|t| !t.is_empty()) else { return };
        if let Some(chunks) = clipboard_chunks(WINDOW, &text) {
            self.out.extend(chunks);
            self.log.push(format!("copied {} bytes", text.len()));
        }
    }

    /// Ctrl+Shift+V, Shift+Insert: ask for the clipboard.
    fn request_paste(&mut self) {
        if self.image.is_none() {
            return;
        }
        self.paste_serial = self.paste_serial.wrapping_add(1);
        self.out.push(Request::RequestPaste { id: WINDOW, serial: self.paste_serial });
    }

    /// Type pasted text: line breaks as `CR` (Enter), other control
    /// characters dropped (a paste cannot smuggle escape sequences, the
    /// end marker included), between `CSI 200~` and `CSI 201~` when the
    /// program asked for bracketed paste.
    fn type_paste(&mut self, text: &str) {
        let clean: String = text
            .replace("\r\n", "\r")
            .chars()
            .map(|c| if c == '\n' { '\r' } else { c })
            .filter(|&c| !c.is_control() || matches!(c, '\r' | '\t'))
            .collect();
        if clean.is_empty() {
            return;
        }
        let bracketed = self.screen.modes().bracketed_paste;
        if bracketed {
            self.input.extend_from_slice(b"\x1b[200~");
        }
        self.input.extend_from_slice(clean.as_bytes());
        if bracketed {
            self.input.extend_from_slice(b"\x1b[201~");
        }
        self.screen.scroll_view(-(self.screen.view() as isize));
    }

    /// The wheel: mouse reports when the program asked for them, else the
    /// scrollback (3 lines a notch; up is positive).
    fn wheel(&mut self, x: u32, y: u32, delta: i16) {
        let Some(m) = self.m else { return };
        let modes = self.screen.modes();
        if modes.mouse != vt::Mouse::Off && modes.sgr_mouse {
            let col = ((x as i32 - m.pad).max(0) / m.fw) as usize + 1;
            let row = ((y as i32 - m.pad).max(0) / m.fh) as usize + 1;
            let b = if delta > 0 { 64 } else { 65 };
            for _ in 0..delta.unsigned_abs().min(10) {
                self.input.extend_from_slice(format!("\x1b[<{b};{col};{row}M").as_bytes());
            }
        } else if self.screen.alternate() {
            // A full-screen program without mouse reports: arrows, as xterm's
            // alternate scroll mode does.
            let key = if delta > 0 { keys::UP } else { keys::DOWN };
            for _ in 0..3 * delta.unsigned_abs().min(10) {
                self.input.extend(key_bytes(key, 0, None, modes.app_cursor));
            }
        } else {
            self.screen.scroll_view(3 * isize::from(delta));
        }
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
        self.screen.set_colours(channels(FG), channels(BG));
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
        (self.anchor, self.selection) = (None, None);
        self.image = Some(Image::new(width, height, BG));
        let mut damage = Damage::new(width, height);
        damage.add_screen();
        self.damage = Some(damage);
        self.painted_cursor = None;
        self.out.push(Request::Attach { id: WINDOW, width, height, stride: width });
        self.resized = self.size();
        // How much text shows and how much went up into the scrollback: the
        // smoke test checks that a shrink and a grow give every row back.
        let shown = (0..rows).filter(|&y| !self.screen.row_text(y).is_empty()).count();
        let kept = self.screen.history_len();
        self.log.push(format!("resized to {cols}x{rows} cells ({shown} rows of text shown, {kept} in the scrollback)"));
    }

    /// Paint the rows that changed (and where the cursor was and is).
    fn repaint(&mut self) {
        let Some(m) = self.m else { return };
        if self.screen.modes().sync {
            if self.sync_since.get_or_insert_with(std::time::Instant::now).elapsed() < SYNC_HOLD {
                return;
            }
        } else {
            self.sync_since = None;
        }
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
        let sel = self.selection.filter(|s| s.alternate == self.screen.alternate());
        let top = self.screen.view_top();
        let (Some(img), Some(damage)) = (self.image.as_mut(), self.damage.as_mut()) else { return };
        for (y, _) in rows.iter().enumerate().filter(|(_, d)| **d) {
            let selected = sel.and_then(|s| s.columns(top + y, m.cols));
            let r = paint_row(&m, &self.screen, img, y, cursor, self.focused, selected);
            damage.add(r);
        }
    }
}

fn colour(c: Colour, default: Color, bold: bool) -> Color {
    match c {
        Colour::Default => default,
        Colour::Index(i) if i < 16 => {
            let i = if bold && i < 8 { i + 8 } else { i };
            PALETTE[usize::from(i)]
        }
        Colour::Index(i) => {
            let (r, g, b) = vt::xterm_colour(i).unwrap_or((0, 0, 0));
            rgb(r, g, b)
        }
        Colour::Rgb(r, g, b) => rgb(r, g, b),
    }
}

/// A colour as `(r, g, b)`.
const fn channels(c: Color) -> (u8, u8, u8) {
    let v = rgb24(c);
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Paint row `y` of `screen` into `img`; returns the area painted.
fn paint_row(
    m: &Metrics,
    screen: &Screen,
    img: &mut Image,
    y: usize,
    cursor: Option<(usize, usize)>,
    focused: bool,
    selected: Option<(usize, usize)>,
) -> Rect {
    let mut c = img.canvas();
    let row = Rect::new(m.pad, m.pad + y as i32 * m.fh, m.cols as i32 * m.fw, m.fh);
    let line = (m.fh / 16).max(1);
    for x in 0..m.cols {
        let cell = screen.cell(x, y);
        // The right half of a wide character is painted with its left half.
        if cell.ch == Cell::TAIL && x > 0 && screen.cell(x - 1, y).ch != Cell::TAIL {
            continue;
        }
        let wide = x + 1 < m.cols && screen.cell(x + 1, y).ch == Cell::TAIL && cell.ch != Cell::TAIL;
        let s = cell.style;
        let (mut fg, mut bg) = (colour(s.fg, FG, s.bold), colour(s.bg, BG, false));
        if s.inverse != selected.is_some_and(|(a, b)| (a..b).contains(&x)) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if s.dim {
            fg = lerp(fg, bg, 1, 2);
        }
        if s.hidden {
            fg = bg;
        }
        let r = Rect::new(row.x + x as i32 * m.fw, row.y, m.fw * if wide { 2 } else { 1 }, m.fh);
        let here = cursor.is_some_and(|(cx, cy)| cy == y && (cx == x || (wide && cx == x + 1)));
        let shape = screen.cursor_shape();
        if here && focused && shape == CursorShape::Block {
            (fg, bg) = (BG, CURSOR);
        }
        c.fill(r, bg);
        if cell.ch != ' ' && cell.ch != Cell::TAIL {
            if m.font.has(cell.ch) {
                c.glyph(m.font, r.x, r.y, cell.ch, fg);
            } else if !symbol::draw(&mut c, r, cell.ch, fg) {
                // A character the font lacks: a visible box, not a guess.
                c.outline(Rect::new(r.x + 1, r.y + line * 2, r.w - 2, r.h - line * 4), 1, fg);
            }
        }
        if s.underline {
            c.fill(Rect::new(r.x, r.y + m.fh - 2 * line, r.w, line), fg);
        }
        if s.strike {
            c.fill(Rect::new(r.x, r.y + m.fh / 2, r.w, line), fg);
        }
        if here {
            match (focused, shape) {
                (false, _) => c.outline(r, 1, CURSOR),
                (true, CursorShape::Block) => {}
                (true, CursorShape::Underline) => c.fill(Rect::new(r.x, r.y + m.fh - 2 * line, r.w, 2 * line), CURSOR),
                (true, CursorShape::Bar) => c.fill(Rect::new(r.x, r.y, 2 * line, m.fh), CURSOR),
            }
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(t: &mut Terminal, code: u16, mods: u8, ch: Option<char>) {
        t.handle(Event::Key { id: WINDOW, code, state: KeyState::Pressed, mods, ch }).expect("key");
    }

    fn connected() -> Terminal {
        let mut t = Terminal::new();
        assert_eq!(t.take_requests(), [Request::Hello { version: VERSION, name: NAME.into() }]);
        t.handle(Event::Welcome { version: VERSION, width: 1280, height: 800 }).expect("welcome");
        t
    }

    #[test]
    fn a_click_opens_a_link() {
        use sovereign_wire::PointerButton::Left;
        let mut t = connected();
        t.take_requests();
        t.take_log();
        t.feed(b"see \x1b]8;;https://example.com/p?code=secret\x1b\\the docs\x1b]8;;\x1b\\ now\r\n");
        let at = |col: u32, row: u32| (4 + col * 8 + 3, 4 + row * 16 + 5);
        let click = |t: &mut Terminal, (x, y): (u32, u32)| {
            t.handle(Event::Button { id: WINDOW, x, y, button: Left, pressed: true }).expect("press");
            t.handle(Event::Button { id: WINDOW, x, y, button: Left, pressed: false }).expect("release");
        };
        click(&mut t, at(5, 0));
        assert_eq!(t.take_links(), ["https://example.com/p?code=secret"]);
        // Logged without its query.
        assert_eq!(t.take_log(), ["click on a link: opening https://example.com/p"]);
        // Off the link, a click is only a click.
        click(&mut t, at(14, 0));
        assert!(t.take_links().is_empty());
        // A drag that starts on the link selects, and opens nothing.
        let ((x0, y0), (x1, y1)) = (at(5, 0), at(9, 0));
        t.handle(Event::Button { id: WINDOW, x: x0, y: y0, button: Left, pressed: true }).expect("press");
        t.handle(Event::Motion { id: WINDOW, x: x1, y: y1, buttons: Left.bit() }).expect("drag");
        t.handle(Event::Button { id: WINDOW, x: x1, y: y1, button: Left, pressed: false }).expect("release");
        assert!(t.take_links().is_empty());
        assert_eq!(t.selected_text().as_deref(), Some("he do"));
        // Pressed on the link, released elsewhere: nothing.
        t.handle(Event::Button { id: WINDOW, x: x0, y: y0, button: Left, pressed: true }).expect("press");
        t.handle(Event::Button { id: WINDOW, x: x1, y: y1, button: Left, pressed: false }).expect("release");
        assert!(t.take_links().is_empty());
        // The program asked for mouse reports: its clicks are its own.
        t.feed(b"\x1b[?1000;1006h");
        t.take_input();
        click(&mut t, at(5, 0));
        assert!(t.take_links().is_empty());
        assert!(!t.take_input().is_empty(), "reported");
    }

    #[test]
    fn opens_a_120x36_window() {
        let mut t = connected();
        assert_eq!(t.size(), Some((120, 36, 960, 576)));
        let r = t.take_requests();
        // 120x36 cells of 8x16 plus 4 pixels of padding each side.
        assert_eq!(r[0], Request::CreateWindow { id: WINDOW, title: TITLE.into(), width: 968, height: 584 });
        assert_eq!(r[1], Request::Resizable { id: WINDOW, min_width: 168, min_height: 88 });
        assert_eq!(r[2], Request::Attach { id: WINDOW, width: 968, height: 584, stride: 968 });
        assert!(matches!(r[3], Request::Commit { id: WINDOW, serial: 1, .. }));
        assert_eq!(t.take_log(), ["connected: 1280x800, 120x36 cells, font Spleen 8x16"]);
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
        // Application cursor mode.
        t.feed(b"\x1b[?1h");
        key(&mut t, keys::UP, 0, None);
        assert_eq!(t.take_input(), b"\x1bOA");
    }

    #[test]
    fn titles_from_osc_once_and_capped() {
        let mut t = connected();
        t.take_requests();
        t.feed(b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07");
        let r = t.take_requests();
        assert!(r.contains(&Request::SetTitle { id: WINDOW, title: "\u{2733} Claude Code".into() }), "{r:?}");
        t.feed(b"\x1b]0;\xe2\x9c\xb3 Claude Code\x07");
        assert!(!t.take_requests().iter().any(|r| matches!(r, Request::SetTitle { .. })), "unchanged: not sent");
        t.feed(format!("\x1b]2;{}\x07", "\u{e9}".repeat(300)).as_bytes());
        let r = t.take_requests();
        let title = r.iter().find_map(|r| if let Request::SetTitle { title, .. } = r { Some(title) } else { None });
        assert_eq!(title.map(String::len), Some(256), "two-byte characters up to the 256-byte limit");
        t.feed(b"\x1b]2;\x07");
        assert!(t.take_requests().contains(&Request::SetTitle { id: WINDOW, title: TITLE.into() }));
    }

    #[test]
    fn xterm_key_sequences() {
        let k = |code, m, ch| key_bytes(code, m, ch, false);
        assert_eq!(k(keys::DELETE, 0, None), b"\x1b[3~");
        assert_eq!(k(3, 0, Some('\u{e9}')), "\u{e9}".as_bytes());
        assert_eq!(k(keys::RIGHT, mods::CTRL, None), b"\x1b[1;5C");
        assert_eq!(k(keys::HOME, mods::SHIFT, None), b"\x1b[1;2H");
        assert_eq!(k(keys::DELETE, mods::CTRL, None), b"\x1b[3;5~");
        assert_eq!(k(keys::TAB, mods::SHIFT, None), b"\x1b[Z");
        assert_eq!(k(keys::ENTER, mods::SHIFT, None), b"\x1b\r");
        assert_eq!(k(keys::ENTER, mods::ALT, None), b"\x1b\r");
        assert_eq!(k(keys::BACKSPACE, mods::ALT, None), b"\x1b\x7f");
        assert_eq!(k(48, mods::ALT, Some('b')), b"\x1bb");
        assert_eq!(k(46, mods::CTRL | mods::ALT, None), b"\x1b\x03");
        assert_eq!(k(keys::F1, 0, None), b"\x1bOP");
        assert_eq!(k(keys::F1, mods::CTRL, None), b"\x1b[1;5P");
        assert_eq!(k(keys::F5, 0, None), b"\x1b[15~");
        assert_eq!(k(keys::F12, 0, None), b"\x1b[24~");
        assert_eq!(key_bytes(keys::LEFT, 0, None, true), b"\x1bOD");
        assert_eq!(key_bytes(keys::LEFT, mods::CTRL, None, true), b"\x1b[1;5D");
    }

    #[test]
    fn scrollback_wheel_focus_and_mouse_reports() {
        let mut t = connected();
        t.take_requests();
        for i in 0..80 {
            t.feed(format!("line {i}\r\n").as_bytes());
        }
        t.handle(Event::Scroll { id: WINDOW, x: 10, y: 10, delta: 2 }).expect("wheel");
        assert_eq!(t.screen().view(), 6);
        key(&mut t, keys::PAGEUP, mods::SHIFT, None);
        assert_eq!(t.screen().view(), 6 + 35);
        assert!(t.take_input().is_empty(), "Shift+PgUp types nothing");
        // A key snaps back and is typed.
        key(&mut t, 23, 0, Some('i'));
        assert_eq!((t.screen().view(), t.take_input()), (0, b"i".to_vec()));
        // Focus reports when asked for.
        t.feed(b"\x1b[?1004h");
        t.handle(Event::Focus { id: WINDOW, focused: true }).expect("focus");
        assert_eq!(t.take_input(), b"\x1b[I");
        // SGR mouse reports for the wheel; on the alternate screen without
        // them, arrows.
        t.feed(b"\x1b[?1049h\x1b[?1000;1006h");
        t.handle(Event::Scroll { id: WINDOW, x: 4 + 8 * 2, y: 4 + 16, delta: -1 }).expect("wheel");
        assert_eq!(t.take_input(), b"\x1b[<65;3;2M");
        t.feed(b"\x1b[?1000l");
        t.handle(Event::Scroll { id: WINDOW, x: 4, y: 4, delta: 1 }).expect("wheel");
        assert_eq!(t.take_input(), b"\x1b[A\x1b[A\x1b[A");
    }

    #[test]
    fn selecting_copying_pasting_and_mouse_reports() {
        use sovereign_wire::PointerButton::Left;
        let mut t = connected();
        t.take_requests();
        t.take_log();
        t.feed(b"hello world\r\nsecond line\r\n");
        // Content pixels of a cell: 4 pixels of padding, 8x16 cells.
        let at = |col: u32, row: u32| (4 + col * 8 + 3, 4 + row * 16 + 5);
        let ((x0, y0), (x1, y1)) = (at(6, 0), at(5, 1));
        t.handle(Event::Button { id: WINDOW, x: x0, y: y0, button: Left, pressed: true }).expect("press");
        t.handle(Event::Motion { id: WINDOW, x: x1, y: y1, buttons: Left.bit() }).expect("drag");
        t.handle(Event::Button { id: WINDOW, x: x1, y: y1, button: Left, pressed: false }).expect("release");
        assert_eq!(t.selected_text().as_deref(), Some("world\nsecond"));
        assert!(t.take_input().is_empty(), "no reports: the program did not ask");
        let clip = |r: Vec<Request>| -> Vec<Request> {
            r.into_iter().filter(|r| matches!(r, Request::SetClipboard { .. } | Request::RequestPaste { .. })).collect()
        };
        key(&mut t, keys::C, mods::CTRL | mods::SHIFT, None);
        assert_eq!(
            clip(t.take_requests()),
            [Request::SetClipboard { id: WINDOW, total: 12, offset: 0, bytes: b"world\nsecond".to_vec() }]
        );
        assert_eq!(t.take_log(), ["copied 12 bytes"]);
        assert!(t.take_input().is_empty(), "Ctrl+Shift+C types nothing");
        // A click clears it.
        t.handle(Event::Button { id: WINDOW, x: x0, y: y0, button: Left, pressed: true }).expect("press");
        assert_eq!(t.selected_text(), None);
        t.handle(Event::Button { id: WINDOW, x: x0, y: y0, button: Left, pressed: false }).expect("release");

        // Pasting: line breaks become Enter, escape sequences cannot ride along.
        key(&mut t, keys::V, mods::CTRL | mods::SHIFT, None);
        assert_eq!(clip(t.take_requests()), [Request::RequestPaste { id: WINDOW, serial: 1 }]);
        let paste = |serial, text: &[u8]| Event::Paste {
            id: WINDOW,
            serial,
            total: text.len() as u32,
            offset: 0,
            bytes: text.to_vec(),
        };
        t.handle(paste(1, b"a\r\nb\nc\x1b[201~d")).expect("paste");
        assert_eq!(t.take_input(), b"a\rb\rc[201~d");
        t.feed(b"\x1b[?2004h");
        key(&mut t, keys::INSERT, mods::SHIFT, None);
        assert_eq!(clip(t.take_requests()), [Request::RequestPaste { id: WINDOW, serial: 2 }]);
        t.handle(paste(1, b"stale")).expect("an old serial");
        t.handle(paste(2, b"")).expect("nothing to paste");
        assert!(t.take_input().is_empty());
        key(&mut t, keys::INSERT, mods::SHIFT, None);
        t.take_requests();
        t.handle(paste(3, b"x")).expect("paste");
        assert_eq!(t.take_input(), b"\x1b[200~x\x1b[201~");

        // OSC 52 sets the clipboard.
        t.feed(b"\x1b]52;c;aGk=\x07");
        assert_eq!(
            clip(t.take_requests()),
            [Request::SetClipboard { id: WINDOW, total: 2, offset: 0, bytes: b"hi".to_vec() }]
        );

        // With SGR mouse reports on, the pointer goes to the program.
        t.feed(b"\x1b[?1002h\x1b[?1006h");
        let (x, y) = at(2, 3);
        t.handle(Event::Button { id: WINDOW, x, y, button: Left, pressed: true }).expect("press");
        t.handle(Event::Motion { id: WINDOW, x: x + 8, y, buttons: Left.bit() }).expect("drag");
        t.handle(Event::Motion { id: WINDOW, x: x + 16, y, buttons: 0 }).expect("move: not reported in 1002");
        t.handle(Event::Button { id: WINDOW, x, y, button: Left, pressed: false }).expect("release");
        assert_eq!(t.take_input(), b"\x1b[<0;3;4M\x1b[<32;4;4M\x1b[<0;3;4m");
        assert_eq!(t.selected_text(), None, "no selection while reporting");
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
        assert_eq!(t.take_log(), ["resized to 78x47 cells (1 rows of text shown, 0 in the scrollback)"]);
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

    /// A drag that shrinks the window to its smallest and grows it back
    /// (what the 9800X3D showed wiping everything but the prompt): every
    /// line comes back, and the rows are painted again.
    #[test]
    fn a_resize_round_trip_keeps_and_repaints_the_text() {
        let mut t = connected();
        t.take_requests();
        let mut out = String::new();
        for i in 0..30 {
            out.push_str(&format!("output line {i}\r\n"));
        }
        out.push_str("sovereign:/# ");
        t.feed(out.as_bytes());
        t.take_requests();
        t.handle(Event::Done { id: WINDOW, serial: 1 }).expect("done");
        let before: Vec<String> = (0..36).map(|y| t.screen().row_text(y)).collect();
        let (w, h) = {
            let img = t.image(WINDOW).expect("image");
            (img.width(), img.height())
        };
        for (serial, (width, height)) in [(1, (168, 88)), (2, (w, h))] {
            t.handle(Event::Configure { id: WINDOW, serial, width, height }).expect("configure");
            t.take_requests();
            t.handle(Event::Done { id: WINDOW, serial: serial + 1 }).expect("done");
            t.take_requests();
        }
        let after: Vec<String> = (0..36).map(|y| t.screen().row_text(y)).collect();
        assert_eq!(after, before);
        let log = t.take_log();
        assert_eq!(
            log[1..],
            [
                "resized to 20x5 cells (5 rows of text shown, 26 in the scrollback)",
                "resized to 120x36 cells (31 rows of text shown, 0 in the scrollback)"
            ]
        );
        assert_eq!(t.screen().row_text(0), "output line 0");
        // The first row is painted: some pixel of it is not the background.
        let img = t.image(WINDOW).expect("image");
        let m = t.m.expect("metrics");
        let ink = (0..m.fh as u32)
            .flat_map(|y| (0..(m.fw * 13) as u32).map(move |x| (x, y)))
            .any(|(x, y)| img.pixel(m.pad as u32 + x, m.pad as u32 + y) != Some(BG));
        assert!(ink, "row 0 painted");
    }
}
