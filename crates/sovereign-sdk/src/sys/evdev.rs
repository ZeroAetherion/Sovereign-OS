// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Raw evdev ioctls (`/dev/input/event*`), uapi `include/uapi/linux/input.h`.

use std::io;
use std::os::fd::BorrowedFd;

use rustix::ioctl::{Getter, IntegerSetter, Opcode, Setter, ioctl, opcode};

/// Bytes of an event-type bit mask (`EV_MAX` = 0x1f).
pub(crate) const TYPE_BYTES: usize = 4;
/// Bytes of a key bit mask (`KEY_MAX` = 0x2ff).
pub(crate) const KEY_BYTES: usize = 96;
/// Bytes of a relative-axis bit mask (`REL_MAX` = 0x0f).
pub(crate) const REL_BYTES: usize = 2;

const GNAME: Opcode = opcode::read::<[u8; 64]>(b'E', 0x06);
const GBIT_TYPES: Opcode = opcode::read::<[u8; TYPE_BYTES]>(b'E', 0x20);
const GBIT_KEY: Opcode = opcode::read::<[u8; KEY_BYTES]>(b'E', 0x21);
const GBIT_REL: Opcode = opcode::read::<[u8; REL_BYTES]>(b'E', 0x22);
const GRAB: Opcode = opcode::write::<i32>(b'E', 0x90);
const SCLOCKID: Opcode = opcode::write::<i32>(b'E', 0xa0);

/// `CLOCK_MONOTONIC`.
const CLOCK_MONOTONIC: i32 = 1;

/// `EVIOCGNAME(64)`: the device name.
pub(crate) fn name(fd: BorrowedFd<'_>) -> io::Result<String> {
    // SAFETY: EVIOCGNAME(64) writes at most 64 bytes (the size in the opcode)
    // into its argument; the output type is `[u8; 64]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Getter::<GNAME, [u8; 64]>::new()) };
    let b = r.map_err(io::Error::from)?;
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    Ok(String::from_utf8_lossy(&b[..end]).into_owned())
}

/// `EVIOCGBIT(0)`: the event types the device reports.
pub(crate) fn type_bits(fd: BorrowedFd<'_>) -> io::Result<[u8; TYPE_BYTES]> {
    // SAFETY: EVIOCGBIT(0, 4) writes at most 4 bytes into a `[u8; 4]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Getter::<GBIT_TYPES, [u8; TYPE_BYTES]>::new()) };
    r.map_err(io::Error::from)
}

/// `EVIOCGBIT(EV_KEY)`: the keys and buttons the device has.
pub(crate) fn key_bits(fd: BorrowedFd<'_>) -> io::Result<[u8; KEY_BYTES]> {
    // SAFETY: EVIOCGBIT(EV_KEY, 96) writes at most 96 bytes into a `[u8; 96]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Getter::<GBIT_KEY, [u8; KEY_BYTES]>::new()) };
    r.map_err(io::Error::from)
}

/// `EVIOCGBIT(EV_REL)`: the relative axes the device has.
pub(crate) fn rel_bits(fd: BorrowedFd<'_>) -> io::Result<[u8; REL_BYTES]> {
    // SAFETY: EVIOCGBIT(EV_REL, 2) writes at most 2 bytes into a `[u8; 2]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Getter::<GBIT_REL, [u8; REL_BYTES]>::new()) };
    r.map_err(io::Error::from)
}

/// `EVIOCGRAB`: take (`on`) or release the device's events exclusively.
pub(crate) fn grab(fd: BorrowedFd<'_>, on: bool) -> io::Result<()> {
    // SAFETY: EVIOCGRAB takes an integer by value (0 or 1), not a pointer:
    // the kernel never dereferences it.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, IntegerSetter::<GRAB>::new_usize(usize::from(on))) };
    r.map_err(io::Error::from)
}

/// `EVIOCSCLOCKID(CLOCK_MONOTONIC)`: stamp events with the monotonic clock.
pub(crate) fn monotonic_clock(fd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: EVIOCSCLOCKID reads one `int` through its pointer argument;
    // `Setter` passes a pointer to its own `i32`, alive for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Setter::<SCLOCKID, i32>::new(CLOCK_MONOTONIC)) };
    r.map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_match_the_uapi() {
        assert_eq!(GNAME as u64, 0x8040_4506);
        assert_eq!(GBIT_TYPES as u64, 0x8004_4520);
        assert_eq!(GBIT_KEY as u64, 0x8060_4521);
        assert_eq!(GRAB as u64, 0x4004_4590);
        assert_eq!(SCLOCKID as u64, 0x4004_45a0);
    }
}
