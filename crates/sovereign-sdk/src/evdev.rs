//! Linux evdev input events, as Popcorn serves them from a USB HID boot
//! keyboard (`/dev/input/event0`) and mouse (`/dev/input/event1`).
//!
//! Reading needs READ on the process's `Object::Input` capability, which
//! Popcorn grants when an xHCI controller is up.

use std::fs::File;
use std::io::Read;

/// `/dev/input/event0`: the keyboard.
pub const KEYBOARD: &str = "/dev/input/event0";
/// `/dev/input/event1`: the mouse.
pub const MOUSE: &str = "/dev/input/event1";
/// `sizeof(struct input_event)` on x86-64.
pub const EVENT_SIZE: usize = 24;

/// Event type `EV_SYN`.
pub const EV_SYN: u16 = 0;
/// Event type `EV_KEY`.
pub const EV_KEY: u16 = 1;
/// Event type `EV_REL`.
pub const EV_REL: u16 = 2;
/// `KEY_ESC`.
pub const KEY_ESC: u16 = 1;
/// `KEY_C`.
pub const KEY_C: u16 = 46;
/// `KEY_LEFTCTRL`.
pub const KEY_LEFTCTRL: u16 = 29;
/// `KEY_RIGHTCTRL`.
pub const KEY_RIGHTCTRL: u16 = 97;

/// One `struct input_event`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    /// Timestamp seconds.
    pub sec: i64,
    /// Timestamp microseconds.
    pub usec: i64,
    /// Event type (`EV_KEY`, ...).
    pub kind: u16,
    /// Code (key code, axis).
    pub code: u16,
    /// Value (`1` press, `0` release, `2` repeat; axis delta).
    pub value: i32,
}

impl InputEvent {
    /// Decode one little-endian x86-64 record.
    pub fn decode(b: &[u8; EVENT_SIZE]) -> Self {
        let i64_at =
            |o: usize| i64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]]);
        Self {
            sec: i64_at(0),
            usec: i64_at(8),
            kind: u16::from_le_bytes([b[16], b[17]]),
            code: u16::from_le_bytes([b[18], b[19]]),
            value: i32::from_le_bytes([b[20], b[21], b[22], b[23]]),
        }
    }

    /// Whether this is a key press (not release or repeat).
    pub const fn is_key_press(&self) -> bool {
        self.kind == EV_KEY && self.value == 1
    }
}

/// A reader of one evdev node.
#[derive(Debug)]
pub struct Device {
    file: File,
}

impl Device {
    /// Open an evdev node (e.g. [`KEYBOARD`]).
    pub fn open(path: &str) -> crate::Result<Self> {
        Ok(Self { file: File::open(path)? })
    }

    /// Open an evdev node for polling with [`Device::try_next_event`]
    /// (`O_NONBLOCK`). Only events that arrive after opening are seen.
    pub fn open_nonblocking(path: &str) -> crate::Result<Self> {
        use rustix::fs::{Mode, OFlags};
        let fd = rustix::fs::open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?;
        Ok(Self { file: File::from(fd) })
    }

    /// Block for the next event.
    pub fn next_event(&mut self) -> crate::Result<InputEvent> {
        let mut b = [0u8; EVENT_SIZE];
        self.file.read_exact(&mut b)?;
        Ok(InputEvent::decode(&b))
    }

    /// The next event if one is queued (a device opened with
    /// [`Device::open_nonblocking`]); `Ok(None)` if none is.
    pub fn try_next_event(&mut self) -> crate::Result<Option<InputEvent>> {
        let mut b = [0u8; EVENT_SIZE];
        match self.file.read(&mut b) {
            Ok(EVENT_SIZE) => Ok(Some(InputEvent::decode(&b))),
            Ok(n) => Err(std::io::Error::other(format!("short evdev read ({n} bytes)"))),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Recognises Ctrl+C in a keyboard's event stream.
///
/// Popcorn v3.1.0 turns USB key presses into terminal text without the Ctrl
/// modifier (Ctrl+C arrives as `c`), so the terminal's `ISIG` never fires
/// from a USB keyboard. A shell feeds the evdev stream of the keyboard
/// through this while a foreground program runs and interrupts it itself.
/// See docs/popcorn-upstream-issues.md.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterruptKeys {
    left_ctrl: bool,
    right_ctrl: bool,
}

impl InterruptKeys {
    /// Feed one event; `true` when it completes Ctrl+C.
    pub fn feed(&mut self, ev: &InputEvent) -> bool {
        if ev.kind != EV_KEY {
            return false;
        }
        let down = ev.value != 0;
        match ev.code {
            KEY_LEFTCTRL => self.left_ctrl = down,
            KEY_RIGHTCTRL => self.right_ctrl = down,
            KEY_C => return ev.value == 1 && (self.left_ctrl || self.right_ctrl),
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent { sec: 0, usec: 0, kind: EV_KEY, code, value }
    }

    #[test]
    fn ctrl_c_detection() {
        let mut k = InterruptKeys::default();
        assert!(!k.feed(&key(KEY_C, 1)), "plain c");
        assert!(!k.feed(&key(KEY_LEFTCTRL, 1)));
        assert!(k.feed(&key(KEY_C, 1)), "ctrl+c");
        assert!(!k.feed(&key(KEY_C, 2)), "auto-repeat is not a new press");
        assert!(!k.feed(&key(KEY_C, 0)));
        assert!(!k.feed(&key(KEY_LEFTCTRL, 0)));
        assert!(!k.feed(&key(KEY_C, 1)), "ctrl released");
        assert!(!k.feed(&key(KEY_RIGHTCTRL, 1)));
        assert!(k.feed(&key(KEY_C, 1)), "right ctrl");
        let syn = InputEvent { sec: 0, usec: 0, kind: EV_SYN, code: 0, value: 0 };
        assert!(!k.feed(&syn));
    }

    #[test]
    fn decode_key_press() {
        let mut b = [0u8; EVENT_SIZE];
        b[0..8].copy_from_slice(&5i64.to_le_bytes());
        b[8..16].copy_from_slice(&250i64.to_le_bytes());
        b[16..18].copy_from_slice(&EV_KEY.to_le_bytes());
        b[18..20].copy_from_slice(&30u16.to_le_bytes());
        b[20..24].copy_from_slice(&1i32.to_le_bytes());
        let e = InputEvent::decode(&b);
        assert_eq!(e, InputEvent { sec: 5, usec: 250, kind: EV_KEY, code: 30, value: 1 });
        assert!(e.is_key_press());
        b[20..24].copy_from_slice(&0i32.to_le_bytes());
        assert!(!InputEvent::decode(&b).is_key_press());
    }
}
