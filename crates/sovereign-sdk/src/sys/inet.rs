// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-inet` (Aetherion v4.2.0): the mapping of one provided
//! socket's region, written from `docs/abi/aetherion-inet.md` alone.
//!
//! The region is shared with the kernel, which writes the transmit ring and
//! two of the four indices while this process runs. None of it ever becomes
//! a Rust reference or slice except the four 64-bit indices, which both
//! sides access only atomically (the ABI's release/acquire rule) and which
//! are exposed only as [`AtomicU64`]. Ring bytes are copied with volatile
//! reads and writes, always inside the mapping.

use std::io;
use std::os::fd::BorrowedFd;
use std::ptr::NonNull;
use std::sync::atomic::AtomicU64;

use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

/// A region's size: 33 pages.
pub(crate) const REGION_BYTES: usize = 33 * 4096;
/// Region `n` is mapped at offset `n << SHIFT`.
const SHIFT: u32 = 20;

/// One socket's region, unmapped on drop.
pub(crate) struct Mapping {
    ptr: NonNull<u8>,
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mapping").finish_non_exhaustive()
    }
}

// SAFETY: the mapping is plain shared memory owned by this value; moving it
// to another thread moves the only handle to it. Not `Sync`: callers reach
// it through the owning `Region`.
#[allow(unsafe_code)]
unsafe impl Send for Mapping {}

impl Mapping {
    /// Map socket `sock`'s region of the provider descriptor `fd`.
    pub(crate) fn map(fd: BorrowedFd<'_>, sock: u32) -> io::Result<Self> {
        if sock == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "aetherion-inet: no such socket number"));
        }
        let offset = u64::from(sock) << SHIFT;
        // SAFETY: a fresh shared read-write mapping of the device at an
        // address the kernel chooses (null hint, no MAP_FIXED), so it cannot
        // overlap or replace existing memory; never executable.
        #[allow(unsafe_code)]
        let r = unsafe {
            mmap(std::ptr::null_mut(), REGION_BYTES, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, fd, offset)
        };
        let p = r.map_err(io::Error::from)?;
        let ptr = NonNull::new(p.cast::<u8>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        Ok(Self { ptr })
    }

    /// Index word `i` (0 `tx_head`, 1 `tx_tail`, 2 `rx_head`, 3 `rx_tail`).
    pub(crate) fn index(&self, i: usize) -> &AtomicU64 {
        assert!(i < 4, "aetherion-inet: index {i}");
        // SAFETY: word `i` (< 4, checked above) lies at bytes `8 i .. 8 i + 8`
        // of the live mapping, which is page aligned, so the word is
        // 8-aligned. The kernel and this process access these words only
        // atomically (the ABI's rule), so a shared `&AtomicU64` to them is
        // sound; the borrow cannot outlive `self`, which owns the mapping.
        #[allow(unsafe_code)]
        let a = unsafe { AtomicU64::from_ptr(self.ptr.as_ptr().add(8 * i).cast::<u64>()) };
        a
    }

    /// Copy `out.len()` bytes at `off` out of the region (`false`, nothing
    /// copied, if the range is not inside it).
    pub(crate) fn read(&self, off: usize, out: &mut [u8]) -> bool {
        if off.checked_add(out.len()).is_none_or(|e| e > REGION_BYTES) {
            return false;
        }
        let base = self.ptr.as_ptr();
        // SAFETY: `off .. off + out.len()` lies inside the live mapping
        // (checked above). The kernel may write the region concurrently, so
        // it is copied with volatile byte reads into private memory; no
        // reference to the shared memory is created.
        #[allow(unsafe_code)]
        unsafe {
            for (i, b) in out.iter_mut().enumerate() {
                *b = base.add(off + i).read_volatile();
            }
        }
        true
    }

    /// Copy `data` into the region at `off` (`false`, nothing written, if
    /// the range is not inside it).
    pub(crate) fn write(&self, off: usize, data: &[u8]) -> bool {
        if off.checked_add(data.len()).is_none_or(|e| e > REGION_BYTES) {
            return false;
        }
        let base = self.ptr.as_ptr();
        // SAFETY: `off .. off + data.len()` lies inside the live read-write
        // mapping (checked above). Callers write only ring bytes the kernel
        // does not read (beyond the index they publish afterwards); volatile
        // byte stores, no reference to the shared memory.
        #[allow(unsafe_code)]
        unsafe {
            for (i, b) in data.iter().enumerate() {
                base.add(off + i).write_volatile(*b);
            }
        }
        true
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: exactly the mapping `map` created; no pointer into it
        // outlives `self` (every access copies in or out, and `index`
        // borrows `self`).
        #[allow(unsafe_code)]
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), REGION_BYTES) };
    }
}
