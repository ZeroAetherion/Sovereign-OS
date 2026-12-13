//! `mmap(MAP_SHARED)` of DRM dumb buffers.

use std::io;
use std::os::fd::BorrowedFd;
use std::ptr::NonNull;

use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

/// A DRM dumb buffer mapped read-write, unmapped on drop.
///
/// Why handing out `&mut [u32]` is sound here (and only here):
/// * The memory belongs to a dumb buffer of *this process's* DRM client.
///   GEM handles are per open file, Popcorn has no PRIME or flink export,
///   and the SDK never exposes the card's file descriptor, so no other
///   process can map the buffer.
/// * The kernel never writes a dumb buffer: scanout and `DIRTYFB` only read
///   it (Popcorn's GOP blit and VirtIO-GPU transfers), and only during an
///   ioctl that this process issues with the mapping not borrowed (the
///   borrow of [`Mapping::words`] ends before `dirty` can be called).
/// * A `fork` child would share the pages, but `std::process::Command`
///   children only `exec`, which drops every mapping.
/// * The mapping is page aligned, so `u32` alignment holds, and it is
///   `bytes` long (`bytes` is a multiple of 4 and of the page size).
///
/// Never construct one over memory another process can write (a client's
/// memfd surface): see the module rule in `sys`.
pub(crate) struct Mapping {
    ptr: NonNull<u32>,
    bytes: usize,
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mapping({} bytes)", self.bytes)
    }
}

// SAFETY: a `Mapping` exclusively owns its pages (see above); moving it to
// another thread moves that ownership. It is not `Sync`: `words` needs
// `&mut self`.
#[allow(unsafe_code)]
unsafe impl Send for Mapping {}

impl Mapping {
    /// Map `bytes` of the dumb buffer whose `MAP_DUMB` offset is `offset` on
    /// the DRM file `fd` (a `/dev/dri` file opened read-write by the SDK).
    pub(crate) fn dumb(fd: BorrowedFd<'_>, offset: u64, bytes: usize) -> io::Result<Self> {
        if bytes == 0 || bytes % 4 != 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        // SAFETY: a fresh mapping at an address the kernel chooses (null
        // hint, no MAP_FIXED), so it cannot overlap or replace existing
        // memory. Read-write, shared, never executable.
        #[allow(unsafe_code)]
        let r = unsafe {
            mmap(std::ptr::null_mut(), bytes, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, fd, offset)
        };
        let p = r.map_err(io::Error::from)?;
        let ptr = NonNull::new(p.cast::<u32>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        Ok(Self { ptr, bytes })
    }

    /// The pixels, as 32-bit words.
    pub(crate) fn words(&mut self) -> &mut [u32] {
        // SAFETY: `ptr` is the start of a live, page-aligned, read-write
        // mapping of `bytes` bytes that this `Mapping` owns until drop; no
        // other process or the kernel writes it (type-level comment), and
        // `&mut self` makes this the only borrow in this process.
        #[allow(unsafe_code)]
        let s = unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.bytes / 4) };
        s
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`bytes` are exactly the mapping `dumb` created, and
        // no borrow of it outlives `self` (`words` borrows `self`).
        #[allow(unsafe_code)]
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.bytes) };
    }
}
