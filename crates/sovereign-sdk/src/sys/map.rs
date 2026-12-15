// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `mmap(MAP_SHARED)` of DRM dumb buffers and of this process's own sealed
//! surface memfds (read-write), and read-only views of surfaces other
//! processes own ([`SharedView`]).

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

/// The seals every surface memfd carries before its descriptor leaves the
/// process that made it: its size can never change (`SHRINK`, `GROW`: a
/// mapping can never lose its pages, which on Linux would raise `SIGBUS`
/// in the reader), nobody can write it any more except through the
/// writable mapping its maker took before sealing (`FUTURE_WRITE`: no
/// `write(2)`, no new writable mapping), and no seal can be added later
/// (`SEAL`).
pub(crate) const SURFACE_SEALS: SealFlags =
    SealFlags::SEAL.union(SealFlags::SHRINK).union(SealFlags::GROW).union(SealFlags::FUTURE_WRITE);

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_string())
}

/// Memory mapped read-write that only this process writes, unmapped on
/// drop: a DRM dumb buffer ([`Mapping::dumb`]) or a surface memfd this
/// process made ([`Mapping::surface`]).
///
/// Why handing out `&mut [u32]` is sound here (and only here):
/// * A dumb buffer belongs to *this process's* DRM client. GEM handles are
///   per open file, Aetherion has no PRIME or flink export, and the SDK never
///   exposes the card's file descriptor, so no other process can map it.
///   The kernel never writes a dumb buffer: scanout and `DIRTYFB` only read
///   it, and only during an ioctl that this process issues with the mapping
///   not borrowed (the borrow of [`Mapping::words`] ends before `dirty` can
///   be called).
/// * A surface memfd is mapped read-write by [`Mapping::surface`] and then
///   sealed with [`SURFACE_SEALS`] before the function returns, so before
///   its descriptor can reach another process. From then on no process,
///   this one included, can map it writable again or `write(2)` it, and its
///   size is fixed: the one writable mapping is this one. Other processes
///   (the compositor) can only map it read-only. The kernel does not write
///   memfds on its own.
/// * A `fork` child would share the pages, but `std::process::Command`
///   children only `exec`, which drops every mapping.
/// * The mapping is page aligned, so `u32` alignment holds, and covers
///   `bytes` bytes (`bytes` is a multiple of 4).
///
/// Never construct one over memory another process can write: see the
/// module rule in `sys` and [`SharedView`].
pub(crate) struct Mapping {
    ptr: NonNull<u32>,
    bytes: usize,
}

impl std::fmt::Debug for Mapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mapping({} bytes)", self.bytes)
    }
}

// SAFETY: a `Mapping` is the only writer of its pages (see above); moving
// it to another thread moves that role. It is not `Sync`: `words` needs
// `&mut self`.
#[allow(unsafe_code)]
unsafe impl Send for Mapping {}

impl Mapping {
    /// Map `bytes` of the dumb buffer whose `MAP_DUMB` offset is `offset` on
    /// the DRM file `fd` (a `/dev/dri` file opened read-write by the SDK).
    pub(crate) fn dumb(fd: BorrowedFd<'_>, offset: u64, bytes: usize) -> io::Result<Self> {
        if bytes == 0 || bytes % 4 != 0 {
            return Err(invalid("dumb buffer size"));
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

    /// A new memfd named `name` of `bytes` bytes (zeroed), mapped
    /// read-write, then sealed with [`SURFACE_SEALS`].
    pub(crate) fn surface(name: &str, bytes: usize) -> io::Result<(OwnedFd, Self)> {
        if bytes == 0 || bytes % 4 != 0 {
            return Err(invalid("surface size"));
        }
        let fd = memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        ftruncate(&fd, bytes as u64)?;
        // SAFETY: as in `dumb`: a fresh read-write shared mapping at an
        // address the kernel chooses, never executable. The memfd was made
        // above and has not left this function.
        #[allow(unsafe_code)]
        let r = unsafe {
            mmap(std::ptr::null_mut(), bytes, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, fd.as_fd(), 0)
        };
        let p = r.map_err(io::Error::from)?;
        let ptr = NonNull::new(p.cast::<u32>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        // From here `map` unmaps on every early return.
        let map = Self { ptr, bytes };
        fcntl_add_seals(&fd, SURFACE_SEALS)?;
        if !fcntl_get_seals(&fd)?.contains(SURFACE_SEALS) {
            return Err(io::Error::other("the kernel did not keep the surface seals"));
        }
        Ok((fd, map))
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
        // SAFETY: `ptr`/`bytes` are exactly the mapping `dumb` or `surface`
        // created, and no borrow of it outlives `self` (`words` borrows
        // `self`).
        #[allow(unsafe_code)]
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.bytes) };
    }
}

/// A read-only view of a surface memfd that another process made and can
/// keep writing at any time. It is **never** turned into a Rust reference
/// or slice: every word is copied out with a volatile read
/// ([`SharedView::read`]), so concurrent writes can only make the copy show
/// a mix of old and new pixels, never undefined behaviour.
pub(crate) struct SharedView {
    ptr: NonNull<u32>,
    bytes: usize,
}

impl std::fmt::Debug for SharedView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedView({} bytes)", self.bytes)
    }
}

impl SharedView {
    /// Map the first `bytes` (a multiple of 4, at most `max`) of `fd`
    /// read-only, if it is a memfd that carries every one of
    /// [`SURFACE_SEALS`] and holds at least `bytes`.
    pub(crate) fn open(fd: BorrowedFd<'_>, bytes: usize, max: usize) -> io::Result<Self> {
        if bytes == 0 || bytes % 4 != 0 || bytes > max {
            return Err(invalid("surface size out of range"));
        }
        // F_GET_SEALS fails on anything but a memfd (pipes, files, devices).
        let seals = fcntl_get_seals(fd).map_err(|_| invalid("not a memfd"))?;
        if !seals.contains(SURFACE_SEALS) {
            return Err(invalid("memfd lacks the SEAL|SHRINK|GROW|FUTURE_WRITE seals"));
        }
        // Sealed against shrinking, so the size stays at least this.
        let size = fstat(fd)?.st_size;
        if u64::try_from(size).unwrap_or(0) < bytes as u64 {
            return Err(invalid("memfd smaller than the surface"));
        }
        // SAFETY: a fresh read-only shared mapping at an address the kernel
        // chooses (null hint, no MAP_FIXED): it cannot overlap or replace
        // existing memory, and it lies within the memfd's fixed size.
        #[allow(unsafe_code)]
        let r = unsafe { mmap(std::ptr::null_mut(), bytes, ProtFlags::READ, MapFlags::SHARED, fd, 0) };
        let p = r.map_err(io::Error::from)?;
        let ptr = NonNull::new(p.cast::<u32>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        Ok(Self { ptr, bytes })
    }

    /// Copy `dst.len()` words starting at word `at` into `dst`. Returns
    /// `false` (copying nothing) if that range is not inside the view.
    pub(crate) fn read(&self, at: usize, dst: &mut [u32]) -> bool {
        let Some(end) = at.checked_add(dst.len()) else { return false };
        if end > self.bytes / 4 {
            return false;
        }
        let base = self.ptr.as_ptr();
        // SAFETY: `base + at .. base + end` lies inside the live read-only
        // mapping (checked above; the mapping is page aligned, so each word
        // is aligned) that `self` owns until drop. The pages stay mapped:
        // the memfd is sealed against shrinking, and only `drop` unmaps.
        // Another process may write the words concurrently, so they are
        // read with `read_volatile` one at a time into private memory and
        // no reference to the shared memory is ever created.
        #[allow(unsafe_code)]
        unsafe {
            for (i, d) in dst.iter_mut().enumerate() {
                *d = base.add(at + i).read_volatile();
            }
        }
        true
    }
}

impl Drop for SharedView {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`bytes` are exactly the mapping `open` created, and
        // no pointer into it outlives `self` (`read` only copies out).
        #[allow(unsafe_code)]
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.bytes) };
    }
}
