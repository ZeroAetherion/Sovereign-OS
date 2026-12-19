// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! # sovereign-wire
//!
//! The protocol between `sovereign-compositor` and its clients (the first
//! one is `sovereign-shell`). It is transport-free: this crate only turns
//! messages into bytes and back, checking every length and value, so the
//! compositor can treat each client as untrusted input.
//!
//! ## Transport
//!
//! An `AF_UNIX` stream socket at the abstract name [`SOCKET`]
//! (`sovereign_sdk::unix`). Window contents never travel in messages: a
//! client draws into a sealed memfd surface (`sovereign_sdk::shm`) and
//! passes its descriptor once with [`Request::Attach`]; the descriptor
//! rides on the first byte of that message (`SCM_RIGHTS`). The compositor
//! maps it read-only and copies the damaged rows out on every
//! [`Request::Commit`].
//!
//! ## Framing
//!
//! Every message is a 4-byte header, `op: u16` then `len: u16` (both
//! little-endian), followed by `len` bytes of payload, at most
//! [`MAX_PAYLOAD`]. Integers are little-endian; a string is a `u16` byte
//! count then that much UTF-8 (at most [`MAX_TEXT`] bytes). A payload must
//! be consumed exactly: trailing bytes are an error, as are unknown
//! opcodes. Requests use opcodes `0x01..`, events `0x81..`.
//!
//! ## Conversation
//!
//! 1. The client sends [`Request::Hello`] with [`VERSION`]; the compositor
//!    answers [`Event::Welcome`] with the screen size (clients choose their
//!    font from it, as the compositor does).
//! 2. [`Request::Launcher`] lists entries for the Apps menu; choosing one
//!    sends [`Event::Launch`] back.
//! 3. [`Request::CreateWindow`] names a window (a client-chosen id) and
//!    its content size; [`Request::Attach`] gives it a surface of exactly
//!    that size; the first [`Request::Commit`] shows it. Every commit is
//!    answered with [`Event::Done`] once its pixels were copied: a client
//!    draws its next frame after that.
//! 4. The focused window's owner gets [`Event::Key`] and [`Event::Focus`].
//!    The compositor keeps its own shortcuts (Super, Alt+Tab, Alt+F4,
//!    Ctrl+Alt+Backspace) and the session menu: clients cannot power off,
//!    restart or switch sessions.
//! 5. The pointer: the window whose content is under it gets
//!    [`Event::Motion`] (at most one per round: motion is coalesced),
//!    [`Event::Button`] and [`Event::Scroll`], in content pixels, and
//!    [`Event::Leave`] when the pointer moves off it. A button pressed in a
//!    window holds the pointer there until every button is up (motion and
//!    the release go to it, positions clamped to its content). Title bars,
//!    borders, the bar, the menu and the cursor stay the compositor's.
//! 6. When the user closes a window it is gone at once and its owner gets
//!    [`Event::Closed`]; requests that still name it are ignored.
//! 7. Resizing (version 3): a window whose owner sent [`Request::Resizable`]
//!    may get [`Event::Configure`] with a new content size (when the user
//!    snaps it to half the screen, and back when it is restored). The owner
//!    answers with an [`Request::Attach`] of exactly that size and a
//!    [`Request::Commit`]; the window takes the new size with that commit.
//!    Until then it keeps the old one. Other windows keep the size their
//!    owner chose: a snap only moves them.
//! 8. The clipboard (version 4): the compositor holds one UTF-8 text of at
//!    most [`MAX_CLIPBOARD`] bytes, in RAM. A client replaces it with
//!    [`Request::SetClipboard`] chunks (see [`clipboard_chunks`]) naming
//!    its focused window, and asks for it with [`Request::RequestPaste`];
//!    the answer is [`Event::Paste`] chunks with the same serial
//!    ([`Assembly`] puts either back together). The compositor answers a
//!    paste only for the focused window and only once per key or button
//!    press that reached it in the last second, so no client reads the
//!    clipboard in the background: any other paste is answered empty.
//! 9. Positioned popups (version 5): [`Request::CreatePopup`] opens a
//!    frameless surface for a menu, a drop-down list or a tooltip at an
//!    exact position, relative to its parent's content (a window of the
//!    client or another of its popups) or, with [`popup::SCREEN`], in screen
//!    pixels. It is attached and committed like a window, shown at its first
//!    commit, drawn above its parent (and with it: it moves with the window
//!    it belongs to), and kept inside the work area by the compositor,
//!    which moves it only as far as it must. A [`popup::GRAB`] popup (a
//!    menu) takes the keyboard while it is the topmost one ([`Event::Key`]
//!    names it); a press outside every grabbing popup, or Escape, dismisses
//!    it (the press goes nowhere else). A [`popup::PASSIVE`] one (a tooltip)
//!    takes no input at all: the pointer reaches what lies under it. A
//!    popup the compositor removes (dismissed, its parent closed or
//!    minimized, the focus gone to another window) is answered with
//!    [`Event::Dismissed`], for it and each popup above it; the client's own
//!    [`Request::Destroy`] of one also removes the popups opened on it.
//!    [`Event::Placed`] tells a version 5 client where each of its windows'
//!    and popups' content lies on the screen whenever that changes, so it
//!    can place popups in screen pixels. Popups count against the client's
//!    windows and pixels; [`Request::Resizable`], `SetTitle` and `Activate`
//!    are for windows only.
//!
//! A client that breaks the rules gets [`Event::Error`] and is
//! disconnected; its windows close.

#![forbid(unsafe_code)]

use std::fmt;

/// Protocol version (2: pointer events; 3: [`Request::Resizable`] and
/// [`Event::Configure`]; 4: the clipboard; 5: positioned popups).
pub const VERSION: u16 = 5;
/// The oldest version the compositor still accepts in [`Request::Hello`].
pub const MIN_VERSION: u16 = 2;
/// The compositor's abstract socket name.
pub const SOCKET: &str = "sovereign/wire-1";
/// Header bytes (`op`, `len`).
pub const HEADER: usize = 4;
/// Largest payload.
pub const MAX_PAYLOAD: usize = 4096;
/// Longest string, in bytes.
pub const MAX_TEXT: usize = 256;
/// Most Apps menu entries per client.
pub const MAX_LAUNCHER: usize = 16;
/// Most damage rectangles in one commit.
pub const MAX_DAMAGE: usize = 32;
/// Most bytes a [`Decoder`] holds before a whole message arrives.
pub const MAX_BUFFERED: usize = 64 << 10;
/// Largest clipboard text, in bytes.
pub const MAX_CLIPBOARD: usize = 64 << 10;
/// Most clipboard bytes in one [`Request::SetClipboard`] or
/// [`Event::Paste`].
pub const MAX_CHUNK: usize = 4000;
/// Most popups open on one another, counted from the window (a menu, its
/// submenu, ...).
pub const MAX_POPUP_DEPTH: usize = 8;

/// The flag bits of [`Request::CreatePopup`] (version 5).
pub mod popup {
    /// A menu or a drop-down list: it takes the keyboard while it is the
    /// topmost one, and a press outside every grabbing popup or Escape
    /// dismisses it.
    pub const GRAB: u8 = 1;
    /// A tooltip: no pointer or key input reaches it. Not with [`GRAB`].
    pub const PASSIVE: u8 = 2;
    /// `x`, `y` are screen pixels instead of the parent's content pixels.
    pub const SCREEN: u8 = 4;
    /// Every bit.
    pub const ALL: u8 = 7;
}

/// A rectangle in surface pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    /// Left column.
    pub x: u32,
    /// Top row.
    pub y: u32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl Area {
    /// A rectangle.
    pub const fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    /// The part inside a `width` x `height` surface, if any.
    pub fn clip(self, width: u32, height: u32) -> Option<Self> {
        let right = self.x.saturating_add(self.w).min(width);
        let bottom = self.y.saturating_add(self.h).min(height);
        (self.x < right && self.y < bottom).then(|| Self::new(self.x, self.y, right - self.x, bottom - self.y))
    }
}

/// An Apps menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchEntry {
    /// Sent back in [`Event::Launch`].
    pub id: u32,
    /// Menu text.
    pub label: String,
}

/// Client to compositor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// First message: protocol version and a name for logs.
    Hello {
        /// [`VERSION`].
        version: u16,
        /// Client name.
        name: String,
    },
    /// This client's Apps menu entries (replaces earlier ones).
    Launcher {
        /// At most [`MAX_LAUNCHER`].
        entries: Vec<LaunchEntry>,
    },
    /// A new window, not shown until its first commit.
    CreateWindow {
        /// Client-chosen id, unique among its open windows.
        id: u32,
        /// Title bar text.
        title: String,
        /// Content width in pixels.
        width: u32,
        /// Content height in pixels.
        height: u32,
    },
    /// The window's surface: a sealed memfd, sent with this message.
    Attach {
        /// Window.
        id: u32,
        /// Pixels per row shown (the window's width).
        width: u32,
        /// Rows (the window's height).
        height: u32,
        /// Pixels per row in memory.
        stride: u32,
    },
    /// Show the surface's current pixels in `damage` (empty: all of it).
    Commit {
        /// Window.
        id: u32,
        /// Echoed in [`Event::Done`].
        serial: u32,
        /// Changed areas, at most [`MAX_DAMAGE`].
        damage: Vec<Area>,
    },
    /// New title bar text.
    SetTitle {
        /// Window.
        id: u32,
        /// Title.
        title: String,
    },
    /// Raise and focus one of this client's windows (restoring it if
    /// minimized).
    Activate {
        /// Window.
        id: u32,
    },
    /// Close one of this client's windows.
    Destroy {
        /// Window.
        id: u32,
    },
    /// The window may be resized by the compositor ([`Event::Configure`]),
    /// never below this content size (version 3).
    Resizable {
        /// Window.
        id: u32,
        /// Narrowest content width.
        min_width: u32,
        /// Lowest content height.
        min_height: u32,
    },
    /// One chunk of a new clipboard text (version 4). Offset 0 starts a
    /// text; the chunks follow in order; the last one completes `total`.
    SetClipboard {
        /// The client's focused window.
        id: u32,
        /// The whole text's length in bytes, at most [`MAX_CLIPBOARD`].
        total: u32,
        /// Where this chunk starts.
        offset: u32,
        /// At most [`MAX_CHUNK`] bytes (UTF-8 once put together).
        bytes: Vec<u8>,
    },
    /// Ask for the clipboard (version 4): answered with [`Event::Paste`].
    RequestPaste {
        /// The client's focused window.
        id: u32,
        /// Echoed in the answer.
        serial: u32,
    },
    /// A positioned popup (version 5), not shown until its first commit;
    /// attach a surface of exactly its size, as for a window.
    CreatePopup {
        /// Client-chosen id, unique among its open windows and popups.
        id: u32,
        /// The window or popup it opens on.
        parent: u32,
        /// Left column: in the parent's content, or with [`popup::SCREEN`]
        /// on the screen (may be negative: left of the parent).
        x: i32,
        /// Top row, likewise.
        y: i32,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// [`popup`] bits.
        flags: u8,
    },
}

/// Key event kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    /// Released.
    Released = 0,
    /// Pressed.
    Pressed = 1,
    /// Repeated while held (the compositor's key repeat).
    Repeated = 2,
}

/// Modifier bits of [`Event::Key`].
pub mod mods {
    /// Either Shift.
    pub const SHIFT: u8 = 1;
    /// Either Ctrl.
    pub const CTRL: u8 = 2;
    /// Either Alt.
    pub const ALT: u8 = 4;
    /// Either Super.
    pub const META: u8 = 8;
    /// Caps Lock on.
    pub const CAPS: u8 = 16;
    /// Every bit.
    pub const ALL: u8 = 31;
}

/// Pointer buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    /// Left (primary).
    Left = 1,
    /// Right.
    Right = 2,
    /// Middle.
    Middle = 3,
}

impl PointerButton {
    /// Its bit in [`Event::Motion`]'s `buttons`.
    pub const fn bit(self) -> u8 {
        1 << (self as u8 - 1)
    }
}

/// Every bit of [`Event::Motion`]'s `buttons`.
pub const BUTTONS_ALL: u8 = 7;

/// Compositor to client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Answer to [`Request::Hello`].
    Welcome {
        /// [`VERSION`].
        version: u16,
        /// Screen width.
        width: u32,
        /// Screen height.
        height: u32,
    },
    /// An Apps menu entry was chosen.
    Launch {
        /// [`LaunchEntry::id`].
        entry: u32,
    },
    /// The window gained or lost the keyboard.
    Focus {
        /// Window.
        id: u32,
        /// Whether it has it now.
        focused: bool,
    },
    /// A key, for the focused window.
    Key {
        /// Window.
        id: u32,
        /// Linux key code.
        code: u16,
        /// Press, repeat or release.
        state: KeyState,
        /// [`mods`] bits.
        mods: u8,
        /// The character it types (US layout), if any.
        ch: Option<char>,
    },
    /// The pointer moved over the window's content (or, holding a
    /// button pressed there, anywhere: then clamped to the content).
    Motion {
        /// Window.
        id: u32,
        /// Column in the content.
        x: u32,
        /// Row in the content.
        y: u32,
        /// Buttons held ([`PointerButton::bit`]s).
        buttons: u8,
    },
    /// A pointer button went down or up over the window's content.
    Button {
        /// Window.
        id: u32,
        /// Column in the content.
        x: u32,
        /// Row in the content.
        y: u32,
        /// Which.
        button: PointerButton,
        /// Down (`true`) or up.
        pressed: bool,
    },
    /// The wheel turned over the window's content.
    Scroll {
        /// Window.
        id: u32,
        /// Column in the content.
        x: u32,
        /// Row in the content.
        y: u32,
        /// Detents, up (away from the user) positive.
        delta: i16,
    },
    /// The pointer left the window's content (or the window stopped
    /// getting pointer events: the menu opened).
    Leave {
        /// Window.
        id: u32,
    },
    /// The user closed the window; it is gone.
    Closed {
        /// Window.
        id: u32,
    },
    /// The window's content should become `width` x `height` (version 3,
    /// [`Request::Resizable`] windows only): answer with an `Attach` of
    /// that size and a `Commit`.
    Configure {
        /// Window.
        id: u32,
        /// Counts the window's configures.
        serial: u32,
        /// Content width.
        width: u32,
        /// Content height.
        height: u32,
    },
    /// One chunk of the clipboard, answering [`Request::RequestPaste`]
    /// (version 4); `total` 0: nothing to paste (empty, or refused).
    Paste {
        /// Window.
        id: u32,
        /// [`Request::RequestPaste`]'s serial.
        serial: u32,
        /// The whole text's length in bytes.
        total: u32,
        /// Where this chunk starts.
        offset: u32,
        /// At most [`MAX_CHUNK`] bytes.
        bytes: Vec<u8>,
    },
    /// Where a window's or popup's content lies on the screen (version 5):
    /// sent when it is shown and whenever it moves.
    Placed {
        /// Window or popup.
        id: u32,
        /// Screen column of its top-left content pixel.
        x: i32,
        /// Screen row.
        y: i32,
    },
    /// The compositor removed a popup (version 5): dismissed by a press
    /// outside or Escape, or its parent went away. It is gone.
    Dismissed {
        /// Popup.
        id: u32,
    },
    /// A commit's pixels were taken.
    Done {
        /// Window.
        id: u32,
        /// [`Request::Commit`]'s serial.
        serial: u32,
    },
    /// The client broke the protocol and is being disconnected.
    Error {
        /// Why.
        message: String,
    },
}

/// What can go wrong decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// A header announced more than [`MAX_PAYLOAD`] bytes.
    Oversized(usize),
    /// More than [`MAX_BUFFERED`] bytes without a whole message.
    Overflow,
    /// An opcode this side does not know.
    UnknownOp(u16),
    /// A payload that does not decode exactly.
    Malformed(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Oversized(n) => write!(f, "message of {n} bytes (limit {MAX_PAYLOAD})"),
            WireError::Overflow => write!(f, "more than {MAX_BUFFERED} bytes buffered"),
            WireError::UnknownOp(op) => write!(f, "unknown opcode {op:#06x}"),
            WireError::Malformed(what) => write!(f, "malformed message: {what}"),
        }
    }
}

impl std::error::Error for WireError {}

type Result<T> = std::result::Result<T, WireError>;

/// A message type that can be framed.
pub trait Message: Sized {
    /// Append the framed message to `out`.
    fn encode(&self, out: &mut Vec<u8>);
    /// Decode one payload with opcode `op`.
    fn decode(op: u16, payload: &[u8]) -> Result<Self>;
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// At most [`MAX_TEXT`] bytes of `s`, cut at a character boundary.
    fn str(&mut self, s: &str) {
        let mut end = s.len().min(MAX_TEXT);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16);
        self.buf.extend_from_slice(&s.as_bytes()[..end]);
    }
    fn area(&mut self, a: Area) {
        for v in [a.x, a.y, a.w, a.h] {
            self.u32(v);
        }
    }
    /// At most [`MAX_CHUNK`] bytes of `b`.
    fn bytes(&mut self, b: &[u8]) {
        let b = &b[..b.len().min(MAX_CHUNK)];
        self.u16(b.len() as u16);
        self.buf.extend_from_slice(b);
    }
}

fn frame(op: u16, out: &mut Vec<u8>, body: impl FnOnce(&mut Writer)) {
    let mut w = Writer { buf: Vec::new() };
    body(&mut w);
    debug_assert!(w.buf.len() <= MAX_PAYLOAD, "encoders stay within MAX_PAYLOAD");
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(w.buf.len() as u16).to_le_bytes());
    out.extend_from_slice(&w.buf);
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.rest.len() < n {
            return Err(WireError::Malformed("payload too short"));
        }
        let (a, b) = self.rest.split_at(n);
        self.rest = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&mut self) -> Result<i32> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        if n > MAX_TEXT {
            return Err(WireError::Malformed("string too long"));
        }
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| WireError::Malformed("string is not UTF-8"))
    }
    fn area(&mut self) -> Result<Area> {
        Ok(Area::new(self.u32()?, self.u32()?, self.u32()?, self.u32()?))
    }
    fn bytes(&mut self) -> Result<Vec<u8>> {
        let n = self.count(MAX_CHUNK, "clipboard chunk too long")?;
        Ok(self.take(n)?.to_vec())
    }
    /// `total`, `offset` and a chunk, checked against each other.
    fn chunk(&mut self) -> Result<(u32, u32, Vec<u8>)> {
        let (total, offset, bytes) = (self.u32()?, self.u32()?, self.bytes()?);
        if total as usize > MAX_CLIPBOARD {
            return Err(WireError::Malformed("clipboard too long"));
        }
        if u64::from(offset) + bytes.len() as u64 > u64::from(total) {
            return Err(WireError::Malformed("clipboard chunk past its end"));
        }
        Ok((total, offset, bytes))
    }
    fn count(&mut self, max: usize, what: &'static str) -> Result<usize> {
        let n = self.u16()? as usize;
        if n > max {
            return Err(WireError::Malformed(what));
        }
        Ok(n)
    }
    fn end(self) -> Result<()> {
        if self.rest.is_empty() { Ok(()) } else { Err(WireError::Malformed("trailing bytes")) }
    }
}

mod op {
    pub const HELLO: u16 = 0x01;
    pub const LAUNCHER: u16 = 0x02;
    pub const CREATE_WINDOW: u16 = 0x03;
    pub const ATTACH: u16 = 0x04;
    pub const COMMIT: u16 = 0x05;
    pub const SET_TITLE: u16 = 0x06;
    pub const ACTIVATE: u16 = 0x07;
    pub const DESTROY: u16 = 0x08;
    pub const RESIZABLE: u16 = 0x09;
    pub const SET_CLIPBOARD: u16 = 0x0a;
    pub const REQUEST_PASTE: u16 = 0x0b;
    pub const CREATE_POPUP: u16 = 0x0c;

    pub const WELCOME: u16 = 0x81;
    pub const LAUNCH: u16 = 0x82;
    pub const FOCUS: u16 = 0x83;
    pub const KEY: u16 = 0x84;
    pub const CLOSED: u16 = 0x85;
    pub const DONE: u16 = 0x86;
    pub const ERROR: u16 = 0x87;
    pub const MOTION: u16 = 0x88;
    pub const BUTTON: u16 = 0x89;
    pub const SCROLL: u16 = 0x8a;
    pub const LEAVE: u16 = 0x8b;
    pub const CONFIGURE: u16 = 0x8c;
    pub const PASTE: u16 = 0x8d;
    pub const PLACED: u16 = 0x8e;
    pub const DISMISSED: u16 = 0x8f;
}

impl Request {
    /// Whether a surface descriptor travels with this request.
    pub const fn carries_fd(&self) -> bool {
        matches!(self, Request::Attach { .. })
    }
}

impl Message for Request {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Request::Hello { version, name } => frame(op::HELLO, out, |w| {
                w.u16(*version);
                w.str(name);
            }),
            Request::Launcher { entries } => frame(op::LAUNCHER, out, |w| {
                let n = entries.len().min(MAX_LAUNCHER);
                w.u16(n as u16);
                for e in &entries[..n] {
                    w.u32(e.id);
                    w.str(&e.label);
                }
            }),
            Request::CreateWindow { id, title, width, height } => frame(op::CREATE_WINDOW, out, |w| {
                w.u32(*id);
                w.u32(*width);
                w.u32(*height);
                w.str(title);
            }),
            Request::Attach { id, width, height, stride } => frame(op::ATTACH, out, |w| {
                for v in [*id, *width, *height, *stride] {
                    w.u32(v);
                }
            }),
            Request::Commit { id, serial, damage } => frame(op::COMMIT, out, |w| {
                w.u32(*id);
                w.u32(*serial);
                let n = damage.len().min(MAX_DAMAGE);
                w.u16(n as u16);
                for a in &damage[..n] {
                    w.area(*a);
                }
            }),
            Request::SetTitle { id, title } => frame(op::SET_TITLE, out, |w| {
                w.u32(*id);
                w.str(title);
            }),
            Request::Activate { id } => frame(op::ACTIVATE, out, |w| w.u32(*id)),
            Request::Destroy { id } => frame(op::DESTROY, out, |w| w.u32(*id)),
            Request::Resizable { id, min_width, min_height } => frame(op::RESIZABLE, out, |w| {
                for v in [*id, *min_width, *min_height] {
                    w.u32(v);
                }
            }),
            Request::SetClipboard { id, total, offset, bytes } => frame(op::SET_CLIPBOARD, out, |w| {
                for v in [*id, *total, *offset] {
                    w.u32(v);
                }
                w.bytes(bytes);
            }),
            Request::RequestPaste { id, serial } => frame(op::REQUEST_PASTE, out, |w| {
                w.u32(*id);
                w.u32(*serial);
            }),
            Request::CreatePopup { id, parent, x, y, width, height, flags } => frame(op::CREATE_POPUP, out, |w| {
                w.u32(*id);
                w.u32(*parent);
                w.i32(*x);
                w.i32(*y);
                w.u32(*width);
                w.u32(*height);
                w.u8(*flags & popup::ALL);
            }),
        }
    }

    fn decode(op: u16, payload: &[u8]) -> Result<Self> {
        let mut r = Reader { rest: payload };
        let m = match op {
            op::HELLO => Request::Hello { version: r.u16()?, name: r.str()? },
            op::LAUNCHER => {
                let n = r.count(MAX_LAUNCHER, "too many launcher entries")?;
                let mut entries = Vec::with_capacity(n);
                for _ in 0..n {
                    entries.push(LaunchEntry { id: r.u32()?, label: r.str()? });
                }
                Request::Launcher { entries }
            }
            op::CREATE_WINDOW => {
                Request::CreateWindow { id: r.u32()?, width: r.u32()?, height: r.u32()?, title: r.str()? }
            }
            op::ATTACH => Request::Attach { id: r.u32()?, width: r.u32()?, height: r.u32()?, stride: r.u32()? },
            op::COMMIT => {
                let (id, serial) = (r.u32()?, r.u32()?);
                let n = r.count(MAX_DAMAGE, "too many damage rectangles")?;
                let mut damage = Vec::with_capacity(n);
                for _ in 0..n {
                    damage.push(r.area()?);
                }
                Request::Commit { id, serial, damage }
            }
            op::SET_TITLE => Request::SetTitle { id: r.u32()?, title: r.str()? },
            op::ACTIVATE => Request::Activate { id: r.u32()? },
            op::DESTROY => Request::Destroy { id: r.u32()? },
            op::RESIZABLE => Request::Resizable { id: r.u32()?, min_width: r.u32()?, min_height: r.u32()? },
            op::SET_CLIPBOARD => {
                let id = r.u32()?;
                let (total, offset, bytes) = r.chunk()?;
                Request::SetClipboard { id, total, offset, bytes }
            }
            op::REQUEST_PASTE => Request::RequestPaste { id: r.u32()?, serial: r.u32()? },
            op::CREATE_POPUP => {
                let (id, parent, x, y, width, height) = (r.u32()?, r.u32()?, r.i32()?, r.i32()?, r.u32()?, r.u32()?);
                let flags = r.u8()?;
                if flags & !popup::ALL != 0 {
                    return Err(WireError::Malformed("popup flag bits"));
                }
                if flags & popup::GRAB != 0 && flags & popup::PASSIVE != 0 {
                    return Err(WireError::Malformed("a popup both grabbing and passive"));
                }
                Request::CreatePopup { id, parent, x, y, width, height, flags }
            }
            other => return Err(WireError::UnknownOp(other)),
        };
        r.end()?;
        Ok(m)
    }
}

impl Message for Event {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Event::Welcome { version, width, height } => frame(op::WELCOME, out, |w| {
                w.u16(*version);
                w.u32(*width);
                w.u32(*height);
            }),
            Event::Launch { entry } => frame(op::LAUNCH, out, |w| w.u32(*entry)),
            Event::Focus { id, focused } => frame(op::FOCUS, out, |w| {
                w.u32(*id);
                w.u8(u8::from(*focused));
            }),
            Event::Key { id, code, state, mods, ch } => frame(op::KEY, out, |w| {
                w.u32(*id);
                w.u16(*code);
                w.u8(*state as u8);
                w.u8(*mods & mods::ALL);
                w.u32(ch.map_or(0, u32::from));
            }),
            Event::Motion { id, x, y, buttons } => frame(op::MOTION, out, |w| {
                for v in [*id, *x, *y] {
                    w.u32(v);
                }
                w.u8(*buttons & BUTTONS_ALL);
            }),
            Event::Button { id, x, y, button, pressed } => frame(op::BUTTON, out, |w| {
                for v in [*id, *x, *y] {
                    w.u32(v);
                }
                w.u8(*button as u8);
                w.u8(u8::from(*pressed));
            }),
            Event::Scroll { id, x, y, delta } => frame(op::SCROLL, out, |w| {
                for v in [*id, *x, *y] {
                    w.u32(v);
                }
                w.u16(*delta as u16);
            }),
            Event::Leave { id } => frame(op::LEAVE, out, |w| w.u32(*id)),
            Event::Closed { id } => frame(op::CLOSED, out, |w| w.u32(*id)),
            Event::Configure { id, serial, width, height } => frame(op::CONFIGURE, out, |w| {
                for v in [*id, *serial, *width, *height] {
                    w.u32(v);
                }
            }),
            Event::Paste { id, serial, total, offset, bytes } => frame(op::PASTE, out, |w| {
                for v in [*id, *serial, *total, *offset] {
                    w.u32(v);
                }
                w.bytes(bytes);
            }),
            Event::Placed { id, x, y } => frame(op::PLACED, out, |w| {
                w.u32(*id);
                w.i32(*x);
                w.i32(*y);
            }),
            Event::Dismissed { id } => frame(op::DISMISSED, out, |w| w.u32(*id)),
            Event::Done { id, serial } => frame(op::DONE, out, |w| {
                w.u32(*id);
                w.u32(*serial);
            }),
            Event::Error { message } => frame(op::ERROR, out, |w| w.str(message)),
        }
    }

    fn decode(op: u16, payload: &[u8]) -> Result<Self> {
        let mut r = Reader { rest: payload };
        let m = match op {
            op::WELCOME => Event::Welcome { version: r.u16()?, width: r.u32()?, height: r.u32()? },
            op::LAUNCH => Event::Launch { entry: r.u32()? },
            op::FOCUS => {
                let id = r.u32()?;
                let focused = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(WireError::Malformed("focus flag")),
                };
                Event::Focus { id, focused }
            }
            op::KEY => {
                let (id, code) = (r.u32()?, r.u16()?);
                let state = match r.u8()? {
                    0 => KeyState::Released,
                    1 => KeyState::Pressed,
                    2 => KeyState::Repeated,
                    _ => return Err(WireError::Malformed("key state")),
                };
                let mods = r.u8()?;
                if mods & !mods::ALL != 0 {
                    return Err(WireError::Malformed("modifier bits"));
                }
                let ch = match r.u32()? {
                    0 => None,
                    c => Some(char::from_u32(c).ok_or(WireError::Malformed("character"))?),
                };
                Event::Key { id, code, state, mods, ch }
            }
            op::MOTION => {
                let (id, x, y) = (r.u32()?, r.u32()?, r.u32()?);
                let buttons = r.u8()?;
                if buttons & !BUTTONS_ALL != 0 {
                    return Err(WireError::Malformed("button bits"));
                }
                Event::Motion { id, x, y, buttons }
            }
            op::BUTTON => {
                let (id, x, y) = (r.u32()?, r.u32()?, r.u32()?);
                let button = match r.u8()? {
                    1 => PointerButton::Left,
                    2 => PointerButton::Right,
                    3 => PointerButton::Middle,
                    _ => return Err(WireError::Malformed("pointer button")),
                };
                let pressed = match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(WireError::Malformed("button state")),
                };
                Event::Button { id, x, y, button, pressed }
            }
            op::SCROLL => Event::Scroll { id: r.u32()?, x: r.u32()?, y: r.u32()?, delta: r.u16()? as i16 },
            op::LEAVE => Event::Leave { id: r.u32()? },
            op::CLOSED => Event::Closed { id: r.u32()? },
            op::CONFIGURE => Event::Configure { id: r.u32()?, serial: r.u32()?, width: r.u32()?, height: r.u32()? },
            op::PASTE => {
                let (id, serial) = (r.u32()?, r.u32()?);
                let (total, offset, bytes) = r.chunk()?;
                Event::Paste { id, serial, total, offset, bytes }
            }
            op::PLACED => Event::Placed { id: r.u32()?, x: r.i32()?, y: r.i32()? },
            op::DISMISSED => Event::Dismissed { id: r.u32()? },
            op::DONE => Event::Done { id: r.u32()?, serial: r.u32()? },
            op::ERROR => Event::Error { message: r.str()? },
            other => return Err(WireError::UnknownOp(other)),
        };
        r.end()?;
        Ok(m)
    }
}

/// The [`Request::SetClipboard`] chunks that make `text` window `id`'s
/// clipboard (one empty chunk clears it); `None` when `text` is longer
/// than [`MAX_CLIPBOARD`].
pub fn clipboard_chunks(id: u32, text: &str) -> Option<Vec<Request>> {
    let total = u32::try_from(text.len()).ok().filter(|&t| t as usize <= MAX_CLIPBOARD)?;
    Some(
        chunks(text.as_bytes())
            .map(|(offset, bytes)| Request::SetClipboard { id, total, offset, bytes: bytes.to_vec() })
            .collect(),
    )
}

/// The [`Event::Paste`] chunks that answer a paste with `text` (empty:
/// nothing to paste); a text over [`MAX_CLIPBOARD`] is answered empty.
pub fn paste_chunks(id: u32, serial: u32, text: &str) -> Vec<Event> {
    let text = if text.len() <= MAX_CLIPBOARD { text } else { "" };
    let total = text.len() as u32;
    chunks(text.as_bytes())
        .map(|(offset, bytes)| Event::Paste { id, serial, total, offset, bytes: bytes.to_vec() })
        .collect()
}

/// `(offset, chunk)` pairs covering `b`; one empty chunk for empty `b`.
fn chunks(b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let n = b.len().div_ceil(MAX_CHUNK).max(1);
    (0..n).map(move |i| {
        let at = i * MAX_CHUNK;
        (at as u32, &b[at..(at + MAX_CHUNK).min(b.len())])
    })
}

/// Puts a clipboard text back together from its chunks (either side).
#[derive(Debug, Default)]
pub struct Assembly {
    /// The text under way: its total and the bytes so far.
    open: Option<(u32, Vec<u8>)>,
}

impl Assembly {
    /// Nothing under way.
    pub const fn new() -> Self {
        Self { open: None }
    }

    /// Add one chunk: the whole text once its last chunk arrived. A chunk
    /// at offset 0 starts over; any other must continue the text under way
    /// with its total. Errors: out of order, or not UTF-8.
    pub fn push(&mut self, total: u32, offset: u32, bytes: &[u8]) -> std::result::Result<Option<String>, &'static str> {
        if total as usize > MAX_CLIPBOARD || u64::from(offset) + bytes.len() as u64 > u64::from(total) {
            return Err("clipboard chunk past its end");
        }
        if offset == 0 {
            self.open = Some((total, Vec::new()));
        }
        let Some((t, buf)) = self.open.as_mut() else { return Err("clipboard chunk without its start") };
        if *t != total || buf.len() != offset as usize {
            self.open = None;
            return Err("clipboard chunk out of order");
        }
        buf.extend_from_slice(bytes);
        if buf.len() < total as usize {
            return Ok(None);
        }
        let (_, buf) = self.open.take().unwrap_or_default();
        String::from_utf8(buf).map(Some).map_err(|_| "clipboard text is not UTF-8")
    }
}

/// `msg`, framed, as a new buffer.
pub fn encode<M: Message>(msg: &M) -> Vec<u8> {
    let mut out = Vec::new();
    msg.encode(&mut out);
    out
}

/// Reassembles messages from a byte stream.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    at: usize,
}

impl Decoder {
    /// An empty decoder.
    pub const fn new() -> Self {
        Self { buf: Vec::new(), at: 0 }
    }

    /// Bytes received but not yet decoded.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.at
    }

    /// Append received bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
        if self.at > 0 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        if self.buf.len() + bytes.len() > MAX_BUFFERED {
            return Err(WireError::Overflow);
        }
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    /// The next whole message, if one has arrived. After an error the
    /// stream cannot be trusted: drop the connection.
    pub fn next_message<M: Message>(&mut self) -> Result<Option<M>> {
        let rest = &self.buf[self.at..];
        if rest.len() < HEADER {
            return Ok(None);
        }
        let op = u16::from_le_bytes([rest[0], rest[1]]);
        let len = u16::from_le_bytes([rest[2], rest[3]]) as usize;
        if len > MAX_PAYLOAD {
            return Err(WireError::Oversized(len));
        }
        if rest.len() < HEADER + len {
            return Ok(None);
        }
        let m = M::decode(op, &rest[HEADER..HEADER + len])?;
        self.at += HEADER + len;
        Ok(Some(m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requests() -> Vec<Request> {
        vec![
            Request::Hello { version: VERSION, name: "sovereign-shell".into() },
            Request::Launcher {
                entries: vec![
                    LaunchEntry { id: 1, label: "Welcome".into() },
                    LaunchEntry { id: 2, label: "Notes ✎".into() },
                ],
            },
            Request::CreateWindow { id: 7, title: "Notes".into(), width: 336, height: 176 },
            Request::Attach { id: 7, width: 336, height: 176, stride: 336 },
            Request::Commit { id: 7, serial: 3, damage: vec![Area::new(1, 2, 3, 4), Area::new(0, 0, 336, 176)] },
            Request::Commit { id: 7, serial: 4, damage: vec![] },
            Request::SetTitle { id: 7, title: String::new() },
            Request::Activate { id: 7 },
            Request::Destroy { id: 7 },
            Request::Resizable { id: 7, min_width: 160, min_height: 80 },
            Request::SetClipboard { id: 7, total: 5, offset: 0, bytes: b"h\xc3\xa9".to_vec() },
            Request::SetClipboard { id: 7, total: 0, offset: 0, bytes: vec![] },
            Request::RequestPaste { id: 7, serial: 9 },
            Request::CreatePopup { id: 8, parent: 7, x: -12, y: 30, width: 160, height: 96, flags: popup::GRAB },
            Request::CreatePopup {
                id: 9,
                parent: 8,
                x: i32::MAX,
                y: i32::MIN,
                width: 1,
                height: 1,
                flags: popup::PASSIVE | popup::SCREEN,
            },
        ]
    }

    fn events() -> Vec<Event> {
        vec![
            Event::Welcome { version: VERSION, width: 2560, height: 1440 },
            Event::Launch { entry: 2 },
            Event::Focus { id: 7, focused: true },
            Event::Key { id: 7, code: 30, state: KeyState::Pressed, mods: mods::SHIFT, ch: Some('A') },
            Event::Key { id: 7, code: 14, state: KeyState::Repeated, mods: 0, ch: None },
            Event::Key { id: 7, code: 30, state: KeyState::Released, mods: mods::ALL, ch: Some('é') },
            Event::Motion { id: 7, x: 0, y: 175, buttons: PointerButton::Left.bit() | PointerButton::Middle.bit() },
            Event::Button { id: 7, x: 335, y: 0, button: PointerButton::Right, pressed: true },
            Event::Button { id: 7, x: 1, y: 2, button: PointerButton::Left, pressed: false },
            Event::Scroll { id: 7, x: 3, y: 4, delta: -2 },
            Event::Scroll { id: 7, x: 3, y: 4, delta: i16::MAX },
            Event::Leave { id: 7 },
            Event::Closed { id: 7 },
            Event::Configure { id: 7, serial: 2, width: 1276, height: 1350 },
            Event::Paste { id: 7, serial: 9, total: 6, offset: 2, bytes: b"llo\n".to_vec() },
            Event::Paste { id: 7, serial: 9, total: 0, offset: 0, bytes: vec![] },
            Event::Placed { id: 7, x: -40, y: 1200 },
            Event::Dismissed { id: 8 },
            Event::Done { id: 7, serial: 3 },
            Event::Error { message: "bad".into() },
        ]
    }

    #[test]
    fn round_trips_byte_by_byte() {
        let mut bytes = Vec::new();
        for r in requests() {
            r.encode(&mut bytes);
        }
        let mut d = Decoder::new();
        let mut got = Vec::new();
        for b in &bytes {
            d.push(std::slice::from_ref(b)).expect("push");
            while let Some(m) = d.next_message::<Request>().expect("decode") {
                got.push(m);
            }
        }
        assert_eq!(got, requests());
        assert_eq!(d.buffered(), 0);

        let mut d = Decoder::new();
        for e in events() {
            d.push(&encode(&e)).expect("push");
        }
        let mut got = Vec::new();
        while let Some(m) = d.next_message::<Event>().expect("decode") {
            got.push(m);
        }
        assert_eq!(got, events());
    }

    #[test]
    fn encoders_clamp_to_the_limits() {
        let long = "é".repeat(200); // 400 bytes
        let m = Request::Hello { version: 1, name: long };
        let Request::Hello { name, .. } = Request::decode(0x01, &encode(&m)[HEADER..]).expect("decodes") else {
            unreachable!()
        };
        assert_eq!(name.len(), MAX_TEXT, "cut at a character boundary");
        let m = Request::Commit { id: 1, serial: 1, damage: vec![Area::default(); 100] };
        let Request::Commit { damage, .. } = Request::decode(0x05, &encode(&m)[HEADER..]).expect("decodes") else {
            unreachable!()
        };
        assert_eq!(damage.len(), MAX_DAMAGE);
    }

    #[test]
    fn rejects_malformed_input() {
        let mut d = Decoder::new();
        d.push(&[0x01, 0x00, 0x01, 0x10]).expect("push");
        assert_eq!(d.next_message::<Request>(), Err(WireError::Oversized(0x1001)));

        let mut d = Decoder::new();
        d.push(&[0x99, 0x00, 0x00, 0x00]).expect("push");
        assert_eq!(d.next_message::<Request>(), Err(WireError::UnknownOp(0x99)));
        // Events are not requests.
        let mut d = Decoder::new();
        d.push(&encode(&Event::Launch { entry: 1 })).expect("push");
        assert_eq!(d.next_message::<Request>(), Err(WireError::UnknownOp(0x82)));

        let mut bad = encode(&Request::Destroy { id: 1 });
        bad[2] = 5; // one trailing byte
        bad.push(0);
        let mut d = Decoder::new();
        d.push(&bad).expect("push");
        assert!(matches!(d.next_message::<Request>(), Err(WireError::Malformed(_))));

        let mut bad = encode(&Request::SetTitle { id: 1, title: "ab".into() });
        let n = bad.len();
        bad[n - 1] = 0xff; // not UTF-8
        assert!(Request::decode(0x06, &bad[HEADER..]).is_err());

        let mut lots = vec![0x02, 0x00, 0x02, 0x00];
        lots.extend_from_slice(&(MAX_LAUNCHER as u16 + 1).to_le_bytes());
        assert!(Request::decode(0x02, &lots[HEADER..]).is_err());

        let mut key = encode(&Event::Key { id: 1, code: 2, state: KeyState::Pressed, mods: 0, ch: None });
        let n = key.len();
        key[n - 4..].copy_from_slice(&0xd800u32.to_le_bytes()); // a surrogate
        assert!(Event::decode(0x84, &key[HEADER..]).is_err());

        let mut m = encode(&Event::Motion { id: 1, x: 2, y: 3, buttons: 0 });
        let n = m.len();
        m[n - 1] = 8; // no such button
        assert!(Event::decode(0x88, &m[HEADER..]).is_err());
        let mut b = encode(&Event::Button { id: 1, x: 2, y: 3, button: PointerButton::Middle, pressed: true });
        let n = b.len();
        b[n - 2] = 4; // no such button
        assert!(Event::decode(0x89, &b[HEADER..]).is_err());
        b[n - 2] = 1;
        b[n - 1] = 2; // neither up nor down
        assert!(Event::decode(0x89, &b[HEADER..]).is_err());
        assert!(Event::decode(0x8b, &[1, 0, 0]).is_err(), "short Leave");
        assert!(Event::decode(0x8c, &[0; 15]).is_err(), "short Configure");
        assert!(Request::decode(0x09, &[0; 13]).is_err(), "long Resizable");

        let mut d = Decoder::new();
        assert_eq!(d.push(&vec![0; MAX_BUFFERED + 1]), Err(WireError::Overflow));
    }

    #[test]
    fn clipboard_chunks_put_back_together() {
        let text = "é".repeat(MAX_CHUNK) + "end"; // chunks split characters
        let reqs = clipboard_chunks(3, &text).expect("fits");
        assert_eq!(reqs.len(), 3);
        let mut a = Assembly::new();
        let mut got = None;
        for r in &reqs {
            let bytes = encode(r);
            let Request::SetClipboard { id: 3, total, offset, bytes } =
                Request::decode(0x0a, &bytes[HEADER..]).expect("decodes")
            else {
                panic!("not a chunk")
            };
            assert!(got.is_none(), "complete before the last chunk");
            got = a.push(total, offset, &bytes).expect("in order");
        }
        assert_eq!(got.as_deref(), Some(text.as_str()));
        // Empty clears; too long is refused; pastes chunk the same way.
        assert_eq!(
            clipboard_chunks(1, ""),
            Some(vec![Request::SetClipboard { id: 1, total: 0, offset: 0, bytes: vec![] }])
        );
        assert_eq!(Assembly::new().push(0, 0, &[]), Ok(Some(String::new())));
        assert!(clipboard_chunks(1, &"x".repeat(MAX_CLIPBOARD + 1)).is_none());
        assert_eq!(paste_chunks(1, 2, &"x".repeat(MAX_CLIPBOARD + 1)).len(), 1, "answered empty");
        let p = paste_chunks(1, 2, &"y".repeat(MAX_CLIPBOARD));
        assert_eq!(p.len(), MAX_CLIPBOARD.div_ceil(MAX_CHUNK));
        let mut a = Assembly::new();
        let mut got = None;
        for e in p {
            let Event::Paste { total, offset, bytes, .. } = e else { panic!("not a paste") };
            got = a.push(total, offset, &bytes).expect("in order");
        }
        assert_eq!(got.map(|t| t.len()), Some(MAX_CLIPBOARD));
        // Out of order, a missing start, a wrong total, not UTF-8.
        let mut a = Assembly::new();
        assert!(a.push(10, 4, b"ab").is_err(), "no start");
        a.push(10, 0, b"abcd").expect("start");
        assert!(a.push(10, 6, b"ab").is_err(), "a gap");
        a.push(10, 0, b"abcd").expect("start again");
        assert!(a.push(11, 4, b"ab").is_err(), "another total");
        assert!(Assembly::new().push(2, 0, b"\xff\xfe").is_err(), "not UTF-8");
        assert!(Assembly::new().push(2, 1, b"ab").is_err(), "past the end");
        // Decoding checks the same bounds.
        let mut m = encode(&Request::SetClipboard { id: 1, total: 4, offset: 0, bytes: b"abcd".to_vec() });
        m[8..12].copy_from_slice(&3u32.to_le_bytes()); // total 3 < 4 bytes
        assert!(Request::decode(0x0a, &m[HEADER..]).is_err());
        m[8..12].copy_from_slice(&(MAX_CLIPBOARD as u32 + 1).to_le_bytes());
        assert!(Request::decode(0x0a, &m[HEADER..]).is_err());
        let mut long = vec![0u8; 12];
        long.extend_from_slice(&(MAX_CHUNK as u16 + 1).to_le_bytes());
        long.extend(vec![b'a'; MAX_CHUNK + 1]);
        long[4..8].copy_from_slice(&(MAX_CHUNK as u32 + 1).to_le_bytes());
        assert!(Request::decode(0x0a, &long).is_err(), "chunk over MAX_CHUNK");
    }

    #[test]
    fn popup_flags_are_checked() {
        let m = Request::CreatePopup { id: 1, parent: 2, x: 3, y: 4, width: 5, height: 6, flags: popup::GRAB };
        let mut bytes = encode(&m);
        assert_eq!(bytes.len(), HEADER + 25);
        let n = bytes.len();
        bytes[n - 1] = 8; // no such flag
        assert!(Request::decode(0x0c, &bytes[HEADER..]).is_err());
        bytes[n - 1] = popup::GRAB | popup::PASSIVE;
        assert!(Request::decode(0x0c, &bytes[HEADER..]).is_err(), "grabbing and passive at once");
        bytes[n - 1] = popup::ALL & !popup::PASSIVE;
        assert!(Request::decode(0x0c, &bytes[HEADER..]).is_ok());
        assert!(Request::decode(0x0c, &bytes[HEADER..n - 1 - HEADER + HEADER]).is_err(), "short");
        assert!(Event::decode(0x8e, &[0; 11]).is_err(), "short Placed");
        assert!(Event::decode(0x8f, &[0; 5]).is_err(), "long Dismissed");
    }

    /// `docs/sovereign-wire.md`, the contract a client written without
    /// this crate (Sovereign Wine's driver, in C) implements.
    const DOC: &str = include_str!("../../../docs/sovereign-wire.md");

    /// One field type of the document's layout column.
    #[derive(Debug)]
    enum Ty {
        U8,
        U16,
        I16,
        U32,
        I32,
        Str,
        Bytes,
        List(Vec<(String, Ty)>),
    }

    /// Parse `name:type ...` up to a `}` or the end.
    fn layout<'a>(tokens: &mut impl Iterator<Item = &'a str>) -> Vec<(String, Ty)> {
        let mut fields = Vec::new();
        while let Some(t) = tokens.next() {
            if t == "}" {
                break;
            }
            let (name, ty) = t.split_once(':').unwrap_or_else(|| panic!("field {t:?} has no type"));
            let ty = match ty {
                "u8" => Ty::U8,
                "u16" => Ty::U16,
                "i16" => Ty::I16,
                "u32" => Ty::U32,
                "i32" => Ty::I32,
                "str" => Ty::Str,
                "bytes" => Ty::Bytes,
                "u16*{" => Ty::List(layout(tokens)),
                other => panic!("unknown type {other:?}"),
            };
            fields.push((name.to_string(), ty));
        }
        fields
    }

    /// Consume one value of every field of `fields` from `p`.
    fn walk(fields: &[(String, Ty)], p: &mut &[u8]) {
        fn take<'a>(p: &mut &'a [u8], n: usize) -> &'a [u8] {
            assert!(p.len() >= n, "the document's layout is longer than the payload");
            let (a, b) = p.split_at(n);
            *p = b;
            a
        }
        for (_, ty) in fields {
            match ty {
                Ty::U8 => drop(take(p, 1)),
                Ty::U16 | Ty::I16 => drop(take(p, 2)),
                Ty::U32 | Ty::I32 => drop(take(p, 4)),
                Ty::Str | Ty::Bytes => {
                    let n = take(p, 2);
                    let n = u16::from_le_bytes([n[0], n[1]]) as usize;
                    let b = take(p, n);
                    if matches!(ty, Ty::Str) {
                        assert!(n <= MAX_TEXT && std::str::from_utf8(b).is_ok());
                    }
                }
                Ty::List(group) => {
                    let n = take(p, 2);
                    for _ in 0..u16::from_le_bytes([n[0], n[1]]) {
                        walk(group, p);
                    }
                }
            }
        }
    }

    #[test]
    fn the_document_matches_the_crate() {
        // The message tables: `| op | name | size | layout | since |`.
        let mut rows = std::collections::BTreeMap::new();
        for line in DOC.lines().filter(|l| l.starts_with("| 0x")) {
            let cols: Vec<&str> = line.split('|').map(str::trim).collect();
            let op = u16::from_str_radix(cols[1].trim_start_matches("0x"), 16).expect("opcode");
            let size: Option<usize> = (cols[3] != "var").then(|| cols[3].parse().expect("size"));
            let fields = layout(&mut cols[4].trim_matches('`').split_whitespace());
            let since: u16 = cols[5].parse().expect("since");
            assert!(since <= VERSION);
            assert!(rows.insert(cols[2].to_string(), (op, size, fields)).is_none(), "{} listed twice", cols[2]);
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut check = |debug: String, bytes: Vec<u8>, request: bool| {
            let name = debug.split([' ', '{']).next().expect("a name").to_string();
            let (op, size, fields) = rows.get(&name).unwrap_or_else(|| panic!("{name} is not in the document"));
            assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), *op, "{name}'s opcode");
            assert_eq!(*op < 0x80, request, "{name}: requests below 0x80, events above");
            let payload = &bytes[HEADER..];
            assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]) as usize, payload.len());
            if let Some(size) = size {
                assert_eq!(payload.len(), *size, "{name}'s size");
            }
            let mut rest = payload;
            walk(fields, &mut rest);
            assert!(rest.is_empty(), "{name}: the document's layout leaves {} bytes", rest.len());
            for (field, _) in fields {
                assert!(debug.contains(&format!("{field}: ")), "{name} has no field {field}");
            }
            seen.insert(name);
        };
        for r in requests() {
            check(format!("{r:?}"), encode(&r), true);
        }
        for e in events() {
            check(format!("{e:?}"), encode(&e), false);
        }
        assert_eq!(seen.len(), rows.len(), "every message in the document has a sample here");
        assert_eq!(rows.len(), 12 + 15, "12 requests and 15 events");

        // The constants table: `| `NAME` | value |`.
        let expected: &[(&str, String)] = &[
            ("VERSION", VERSION.to_string()),
            ("MIN_VERSION", MIN_VERSION.to_string()),
            ("SOCKET", format!("`{SOCKET}`")),
            ("HEADER", HEADER.to_string()),
            ("MAX_PAYLOAD", MAX_PAYLOAD.to_string()),
            ("MAX_TEXT", MAX_TEXT.to_string()),
            ("MAX_LAUNCHER", MAX_LAUNCHER.to_string()),
            ("MAX_DAMAGE", MAX_DAMAGE.to_string()),
            ("MAX_BUFFERED", MAX_BUFFERED.to_string()),
            ("MAX_CLIPBOARD", MAX_CLIPBOARD.to_string()),
            ("MAX_CHUNK", MAX_CHUNK.to_string()),
            ("MAX_POPUP_DEPTH", MAX_POPUP_DEPTH.to_string()),
            ("popup::GRAB", popup::GRAB.to_string()),
            ("popup::PASSIVE", popup::PASSIVE.to_string()),
            ("popup::SCREEN", popup::SCREEN.to_string()),
            ("popup::ALL", popup::ALL.to_string()),
            ("mods::SHIFT", mods::SHIFT.to_string()),
            ("mods::CTRL", mods::CTRL.to_string()),
            ("mods::ALT", mods::ALT.to_string()),
            ("mods::META", mods::META.to_string()),
            ("mods::CAPS", mods::CAPS.to_string()),
            ("mods::ALL", mods::ALL.to_string()),
            ("BUTTONS_ALL", BUTTONS_ALL.to_string()),
        ];
        let table: std::collections::BTreeMap<&str, &str> = DOC
            .lines()
            .filter_map(|l| {
                let cols: Vec<&str> = l.split('|').map(str::trim).collect();
                (cols.len() == 4 && cols[0].is_empty() && cols[1].starts_with('`'))
                    .then(|| (cols[1].trim_matches('`'), cols[2]))
            })
            .collect();
        for (name, value) in expected {
            assert_eq!(table.get(name).copied(), Some(value.as_str()), "{name} in the constants table");
        }
        assert_eq!(table.len(), expected.len(), "the constants table lists only these");
        // The popup flag table names the same bits.
        for (bit, name) in [(popup::GRAB, "GRAB"), (popup::PASSIVE, "PASSIVE"), (popup::SCREEN, "SCREEN")] {
            assert!(DOC.contains(&format!("| {bit} | `{name}` |")), "popup flag {name}");
        }
        // Key states and buttons as the document numbers them.
        assert_eq!((KeyState::Released as u8, KeyState::Pressed as u8, KeyState::Repeated as u8), (0, 1, 2));
        assert!(DOC.contains("`state`: 0 released, 1 pressed, 2 repeated"));
        assert_eq!((PointerButton::Left as u8, PointerButton::Right as u8, PointerButton::Middle as u8), (1, 2, 3));
        assert!(DOC.contains("`button` 1 left, 2 right, 3 middle"));
        assert!(DOC.contains("bit 1 left, 2 right, 4 middle"));
        assert_eq!([PointerButton::Left.bit(), PointerButton::Right.bit(), PointerButton::Middle.bit()], [1, 2, 4]);
    }

    #[test]
    fn areas_clip() {
        assert_eq!(Area::new(5, 5, 10, 10).clip(8, 20), Some(Area::new(5, 5, 3, 10)));
        assert_eq!(Area::new(8, 0, 1, 1).clip(8, 8), None);
        assert_eq!(Area::new(u32::MAX, 0, u32::MAX, 1).clip(8, 8), None);
        assert_eq!(Area::new(0, 0, 0, 5).clip(8, 8), None);
    }
}
