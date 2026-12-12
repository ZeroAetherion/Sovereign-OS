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

    /// Block for the next event.
    pub fn next_event(&mut self) -> crate::Result<InputEvent> {
        let mut b = [0u8; EVENT_SIZE];
        self.file.read_exact(&mut b)?;
        Ok(InputEvent::decode(&b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
