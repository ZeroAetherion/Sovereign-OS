// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Aetherion's authority interfaces (v3.2.0+), written from the ABI document
//! (`docs/abi/aetherion-bus.md` in the pinned kernel) alone; no Aetherion crate
//! is linked:
//!
//! * `prctl(PR_AETHERION_CAPS, op, a, b)`: rustix has no generic `prctl`, so
//!   it is issued here as a raw x86-64 `syscall` (the Linux system call
//!   ABI; no libc);
//! * `prctl(PR_AETHERION_WX, op)` (v4.3.0, `docs/abi/aetherion-compat.md`
//!   section 2): the W^X compatibility opt-in, through the same helper;
//! * the `'P'` directory-snapshot ioctls on a directory descriptor.

use std::io;
use std::os::fd::BorrowedFd;

use rustix::ioctl::{Getter, Opcode, Setter, Updater, ioctl, opcode};

/// `PR_AETHERION_CAPS`.
pub(crate) const PR_AETHERION_CAPS: usize = 0x5043_0001;
/// `PR_AETHERION_WX` (Aetherion v4.3.0).
pub(crate) const PR_AETHERION_WX: usize = 0x5043_0002;
/// Bytes of one `LIST` entry.
pub(crate) const CAP_ENTRY: usize = 16;
/// Most entries `LIST` is asked for.
pub(crate) const MAX_CAPS: usize = 256;

const SNAP_CREATE: Opcode = opcode::read::<[u8; 40]>(b'P', 0x10);
const SNAP_ROLLBACK: Opcode = opcode::write::<u64>(b'P', 0x11);
const SNAP_LIST: Opcode = opcode::read_write::<[u8; 16]>(b'P', 0x12);
const SNAP_DROP: Opcode = opcode::write::<u64>(b'P', 0x13);

/// Bytes of one `SNAP_LIST` entry.
pub(crate) const SNAP_ENTRY: usize = 48;
/// Most entries `SNAP_LIST` returns.
pub(crate) const MAX_SNAPS: usize = 64;

/// `prctl(option, a2, a3, a4, a5)`: the return value, or the errno.
#[cfg(target_arch = "x86_64")]
fn prctl(option: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> io::Result<usize> {
    const SYS_PRCTL: usize = 157;
    let ret: isize;
    // SAFETY: the x86-64 Linux system call ABI: number in rax, arguments in
    // rdi, rsi, rdx, r10, r8; the kernel clobbers rcx and r11 and returns
    // in rax. No stack is used. The block may read or write memory (no
    // `nomem`/`readonly`): `PR_AETHERION_CAPS LIST` writes at most `a4`
    // entries to the buffer `a3` points to, which the one caller
    // (`caps_list`) owns, sizes for that many entries and keeps alive and
    // unborrowed across this call. Every other op takes plain integers.
    #[allow(unsafe_code)]
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") SYS_PRCTL as isize => ret,
            in("rdi") option,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            in("r8") a5,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    if (-4095..0).contains(&ret) { Err(io::Error::from_raw_os_error(-ret as i32)) } else { Ok(ret as usize) }
}

#[cfg(not(target_arch = "x86_64"))]
fn prctl(_: usize, _: usize, _: usize, _: usize, _: usize) -> io::Result<usize> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `LIST`: the 16-byte entries (at most [`MAX_CAPS`]) and how many
/// capabilities the process holds.
pub(crate) fn caps_list() -> io::Result<(Vec<[u8; CAP_ENTRY]>, usize)> {
    let mut buf = vec![[0u8; CAP_ENTRY]; MAX_CAPS];
    let held = prctl(PR_AETHERION_CAPS, 1, buf.as_mut_ptr() as usize, MAX_CAPS, 0)?;
    buf.truncate(held.min(MAX_CAPS));
    Ok((buf, held))
}

/// `RESTRICT(kind, keep)`.
pub(crate) fn caps_restrict(kind: u32, keep: u32) -> io::Result<()> {
    prctl(PR_AETHERION_CAPS, 2, kind as usize, keep as usize, 0).map(|_| ())
}

/// `SET_CHILD_SCOPE(kind, mask)` (`kind` 0: every kind).
pub(crate) fn caps_set_child_scope(kind: u32, mask: u32) -> io::Result<()> {
    prctl(PR_AETHERION_CAPS, 3, kind as usize, mask as usize, 0).map(|_| ())
}

/// `GET_CHILD_SCOPE(kind)`.
pub(crate) fn caps_child_scope(kind: u32) -> io::Result<u32> {
    prctl(PR_AETHERION_CAPS, 4, kind as usize, 0, 0).map(|m| m as u32)
}

/// `PR_AETHERION_WX ENABLE`: private W+X mappings for this process's
/// memory, until its next `execve`.
pub(crate) fn wx_enable() -> io::Result<()> {
    prctl(PR_AETHERION_WX, 1, 0, 0, 0).map(|_| ())
}

/// `PR_AETHERION_WX GET`: whether this process's memory is opted in.
pub(crate) fn wx_enabled() -> io::Result<bool> {
    prctl(PR_AETHERION_WX, 2, 0, 0, 0).map(|v| v == 1)
}

/// `SNAP_CREATE` on directory `dir`: the 40-byte record (id, digest).
pub(crate) fn snap_create(dir: BorrowedFd<'_>) -> io::Result<[u8; 40]> {
    // SAFETY: SNAP_CREATE writes exactly 40 bytes (the opcode's size) into
    // the Getter's own `[u8; 40]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(dir, Getter::<SNAP_CREATE, [u8; 40]>::new()) };
    r.map_err(io::Error::from)
}

/// `SNAP_ROLLBACK` of `dir` to snapshot `id`.
pub(crate) fn snap_rollback(dir: BorrowedFd<'_>, id: u64) -> io::Result<()> {
    // SAFETY: SNAP_ROLLBACK reads one u64 through a pointer to the Setter's
    // own value, alive for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(dir, Setter::<SNAP_ROLLBACK, u64>::new(id)) };
    r.map_err(io::Error::from)
}

/// `SNAP_DROP` of snapshot `id` of `dir`.
pub(crate) fn snap_drop(dir: BorrowedFd<'_>, id: u64) -> io::Result<()> {
    // SAFETY: SNAP_DROP reads one u64 through a pointer to the Setter's own
    // value, alive for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(dir, Setter::<SNAP_DROP, u64>::new(id)) };
    r.map_err(io::Error::from)
}

/// `SNAP_LIST` of `dir`: the 48-byte entries (at most [`MAX_SNAPS`]) and
/// the directory's snapshot count.
pub(crate) fn snap_list(dir: BorrowedFd<'_>) -> io::Result<(Vec<[u8; SNAP_ENTRY]>, u32)> {
    let mut buf = vec![[0u8; SNAP_ENTRY]; MAX_SNAPS];
    let mut list = [0u8; 16];
    list[..8].copy_from_slice(&(buf.as_mut_ptr() as u64).to_le_bytes());
    list[8..12].copy_from_slice(&(MAX_SNAPS as u32).to_le_bytes());
    // SAFETY: SNAP_LIST reads and writes the 16-byte list record (a pointer
    // to `list`, alive for the call) and writes at most `capacity` =
    // MAX_SNAPS entries of 48 bytes to `buf`'s heap memory, which holds
    // exactly that many and is neither moved nor borrowed until the call
    // returns.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(dir, Updater::<SNAP_LIST, [u8; 16]>::new(&mut list)) };
    r.map_err(io::Error::from)?;
    let count = u32::from_le_bytes([list[12], list[13], list[14], list[15]]);
    buf.truncate((count as usize).min(MAX_SNAPS));
    Ok((buf, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_match_the_abi() {
        assert_eq!(SNAP_CREATE, 0x8028_5010);
        assert_eq!(SNAP_ROLLBACK, 0x4008_5011);
        assert_eq!(SNAP_LIST, 0xC010_5012);
        assert_eq!(SNAP_DROP, 0x4008_5013);
    }

    #[test]
    fn caps_on_a_kernel_without_them() {
        // Linux has no PR_AETHERION_CAPS: EINVAL, never a crash.
        if std::fs::read_to_string("/proc/version").is_ok_and(|v| !v.contains("aetherion")) {
            assert!(caps_list().is_err());
        }
    }
}
