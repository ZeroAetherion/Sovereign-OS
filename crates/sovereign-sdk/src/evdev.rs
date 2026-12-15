// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Linux evdev input events, as Aetherion serves them from a USB HID boot
//! keyboard (`/dev/input/event0`) and mouse (`/dev/input/event1`).
//!
//! Reading needs READ on the process's `Object::Input` capability, which
//! Aetherion grants when an xHCI controller is up.
//!
//! What Aetherion (v3.1.1 and later) reports:
//! * keyboard: `EV_KEY` codes 1..=248, press (1) and release (0) only: there
//!   are **no repeat events** (value 2), so key repeat is user space's job;
//!   plus `EV_MSC`/`MSC_SCAN`;
//! * mouse: `EV_REL` (`REL_X`, `REL_Y`, `REL_WHEEL`) and `BTN_LEFT`,
//!   `BTN_RIGHT`, `BTN_MIDDLE`; no absolute pointer;
//! * each report ends with `EV_SYN`/`SYN_REPORT`; a queue overflow becomes
//!   one `SYN_DROPPED`.
//!
//! [`Device::grab`] (`EVIOCGRAB`) keeps the events from other readers. Since
//! v3.1.2 a keyboard grab also keeps typed text, echo, `^C` and `^D` from
//! the console terminal (PUI-7), and starting one discards a half-typed
//! console line.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;

/// `/dev/input/event0`: the keyboard.
pub const KEYBOARD: &str = "/dev/input/event0";
/// `/dev/input/event1`: the mouse.
pub const MOUSE: &str = "/dev/input/event1";
/// Where evdev nodes live.
pub const INPUT_DIR: &str = "/dev/input";

/// The `/dev/input/event*` nodes present, in numeric order (the fixed
/// [`KEYBOARD`] and [`MOUSE`] if the directory cannot be listed).
pub fn devices() -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(INPUT_DIR) else {
        return vec![KEYBOARD.into(), MOUSE.into()];
    };
    let mut found: Vec<(u32, String)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let n = name.strip_prefix("event")?.parse().ok()?;
            Some((n, format!("{INPUT_DIR}/{name}")))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

/// `sizeof(struct input_event)` on x86-64.
pub const EVENT_SIZE: usize = 24;

/// Event type `EV_SYN`.
pub const EV_SYN: u16 = 0;
/// Event type `EV_KEY`.
pub const EV_KEY: u16 = 1;
/// Event type `EV_REL`.
pub const EV_REL: u16 = 2;
/// Event type `EV_MSC`.
pub const EV_MSC: u16 = 4;
/// `SYN_REPORT`: end of one report.
pub const SYN_REPORT: u16 = 0;
/// `SYN_DROPPED`: events were lost; resynchronise.
pub const SYN_DROPPED: u16 = 3;
/// `KEY_ESC`.
pub const KEY_ESC: u16 = 1;
/// `REL_X`.
pub const REL_X: u16 = 0;
/// `REL_Y`.
pub const REL_Y: u16 = 1;
/// `REL_WHEEL` (+1 away from the user).
pub const REL_WHEEL: u16 = 8;
/// `BTN_LEFT`.
pub const BTN_LEFT: u16 = 0x110;
/// `BTN_RIGHT`.
pub const BTN_RIGHT: u16 = 0x111;
/// `BTN_MIDDLE`.
pub const BTN_MIDDLE: u16 = 0x112;

/// One `struct input_event`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

/// What a device reports (`EVIOCGBIT`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    types: [u8; crate::sys::evdev::TYPE_BYTES],
    keys: [u8; crate::sys::evdev::KEY_BYTES],
    rel: [u8; crate::sys::evdev::REL_BYTES],
}

fn bit(b: &[u8], n: u16) -> bool {
    b.get(usize::from(n / 8)).is_some_and(|byte| byte & (1 << (n % 8)) != 0)
}

impl Capabilities {
    /// Whether events of type `ev` (`EV_KEY`, `EV_REL`, ...) occur.
    pub fn has_type(&self, ev: u16) -> bool {
        bit(&self.types, ev)
    }

    /// Whether key or button `code` exists.
    pub fn has_key(&self, code: u16) -> bool {
        bit(&self.keys, code)
    }

    /// Whether relative axis `code` exists.
    pub fn has_rel(&self, code: u16) -> bool {
        bit(&self.rel, code)
    }

    /// A pointer: relative X and Y plus a left button.
    pub fn is_pointer(&self) -> bool {
        self.has_type(EV_REL) && self.has_rel(REL_X) && self.has_rel(REL_Y) && self.has_key(BTN_LEFT)
    }

    /// A keyboard: has letter keys (`KEY_A` = 30).
    pub fn is_keyboard(&self) -> bool {
        self.has_type(EV_KEY) && self.has_key(30) && self.has_key(KEY_ESC)
    }
}

impl Device {
    /// Open an evdev node (e.g. [`KEYBOARD`]) for blocking reads.
    pub fn open(path: &str) -> crate::Result<Self> {
        Ok(Self { file: File::open(path)? })
    }

    /// Open an evdev node for non-blocking reads ([`Device::read_available`]),
    /// with monotonic timestamps.
    pub fn open_nonblocking(path: &str) -> crate::Result<Self> {
        let nonblock = i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).unwrap_or(0);
        let file = OpenOptions::new().read(true).custom_flags(nonblock).open(path)?;
        crate::sys::evdev::monotonic_clock(file.as_fd())?;
        Ok(Self { file })
    }

    /// The device's name.
    pub fn name(&self) -> crate::Result<String> {
        crate::sys::evdev::name(self.file.as_fd())
    }

    /// What the device reports.
    pub fn capabilities(&self) -> crate::Result<Capabilities> {
        let fd = self.file.as_fd();
        Ok(Capabilities {
            types: crate::sys::evdev::type_bits(fd)?,
            keys: crate::sys::evdev::key_bits(fd)?,
            rel: crate::sys::evdev::rel_bits(fd)?,
        })
    }

    /// Take the device's events exclusively (`on`) or release them.
    pub fn grab(&self, on: bool) -> crate::Result<()> {
        crate::sys::evdev::grab(self.file.as_fd(), on)
    }

    /// Every queued event, without blocking (empty if none). Needs a device
    /// from [`Device::open_nonblocking`].
    pub fn read_available(&mut self) -> crate::Result<Vec<InputEvent>> {
        let mut out = Vec::new();
        let mut b = [0u8; EVENT_SIZE * 64];
        loop {
            match self.file.read(&mut b) {
                Ok(0) => break,
                Ok(n) => {
                    out.extend(b[..n].as_chunks::<EVENT_SIZE>().0.iter().map(InputEvent::decode));
                    if n < b.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Block for the next event.
    pub fn next_event(&mut self) -> crate::Result<InputEvent> {
        let mut b = [0u8; EVENT_SIZE];
        self.file.read_exact(&mut b)?;
        Ok(InputEvent::decode(&b))
    }
}

impl crate::poll::sealed::Source for Device {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}
impl crate::poll::Pollable for Device {}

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

    #[test]
    fn capability_bits() {
        let mut c = Capabilities {
            types: [0; crate::sys::evdev::TYPE_BYTES],
            keys: [0; crate::sys::evdev::KEY_BYTES],
            rel: [0; crate::sys::evdev::REL_BYTES],
        };
        assert!(!c.is_pointer() && !c.is_keyboard());
        c.types[0] = 0b111; // EV_SYN, EV_KEY, EV_REL
        c.rel[0] = 0b11;
        c.keys[usize::from(BTN_LEFT / 8)] |= 1 << (BTN_LEFT % 8);
        assert!(c.is_pointer() && c.has_rel(REL_Y) && !c.has_rel(REL_WHEEL));
        c.keys[3] |= 1 << 6; // KEY_A = 30
        c.keys[0] |= 1 << 1; // KEY_ESC = 1
        assert!(c.is_keyboard());
    }
}
