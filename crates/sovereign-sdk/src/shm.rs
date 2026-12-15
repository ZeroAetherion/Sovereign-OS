// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Pixel surfaces in shared memory (sealed memfds), the way a client hands
//! its window contents to the compositor.
//!
//! * A client makes a [`Surface`]: a memfd sized `width * height * 4`,
//!   mapped read-write, then sealed `SEAL | SHRINK | GROW | FUTURE_WRITE`
//!   before anything else can see it. It draws through
//!   [`Surface::pixels`] and sends it with [`crate::unix::Stream::send`].
//! * The compositor receives an [`Incoming`] descriptor and turns it into a
//!   [`SharedImage`] with [`SharedImage::open`], which refuses anything but
//!   a memfd carrying all four seals and large enough for the stated size,
//!   maps it **read-only**, and only ever copies pixels out
//!   ([`SharedImage::read_row`]): the client keeps writing it, so it is
//!   never borrowed as a slice.
//!
//! Aetherion v3.1.1 implements memfd seals (`F_ADD_SEALS`/`F_GET_SEALS`) as
//! Linux does, so the same checks hold on the host and on Aetherion.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use crate::sys::map::{Mapping, SharedView};

/// Widest or tallest surface accepted.
pub const MAX_SIDE: u32 = 8192;
/// Largest surface accepted, in bytes (Aetherion's largest memfd: 64 MiB).
pub const MAX_BYTES: usize = 64 << 20;

/// Bytes of a `stride` x `height` surface of 32-bit pixels, if every
/// limit holds (`width <= stride`, sides `1..=MAX_SIDE`, at most
/// [`MAX_BYTES`]).
pub fn surface_bytes(width: u32, height: u32, stride: u32) -> Option<usize> {
    let ok =
        (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height) && (width..=MAX_SIDE).contains(&stride);
    let bytes = (stride as usize).checked_mul(height as usize)?.checked_mul(4)?;
    (ok && bytes <= MAX_BYTES).then_some(bytes)
}

fn invalid(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, what.to_string())
}

/// A surface this process draws into (stride = width).
pub struct Surface {
    fd: OwnedFd,
    map: Mapping,
    width: u32,
    height: u32,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Surface({}x{})", self.width, self.height)
    }
}

impl Surface {
    /// A new, all-zero `width` x `height` surface.
    pub fn new(width: u32, height: u32) -> crate::Result<Self> {
        let bytes = surface_bytes(width, height, width).ok_or_else(|| invalid("surface size out of range"))?;
        let (fd, map) = Mapping::surface("sovereign-surface", bytes)?;
        Ok(Self { fd, map, width, height })
    }

    /// Width (and stride) in pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The pixels, row after row (`width` per row).
    pub fn pixels(&mut self) -> &mut [u32] {
        self.map.words()
    }

    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// A file descriptor received from a peer ([`crate::unix::Stream::recv`]).
/// Nothing is assumed about it until [`SharedImage::open`] checked it;
/// dropping it closes it.
pub struct Incoming {
    fd: OwnedFd,
}

impl std::fmt::Debug for Incoming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Incoming")
    }
}

impl Incoming {
    pub(crate) const fn new(fd: OwnedFd) -> Self {
        Self { fd }
    }
}

/// Another process's surface, mapped read-only and read by copying.
pub struct SharedImage {
    view: SharedView,
    width: u32,
    height: u32,
    stride: u32,
}

impl std::fmt::Debug for SharedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SharedImage({}x{}, stride {})", self.width, self.height, self.stride)
    }
}

impl SharedImage {
    /// Check `fd` (a sealed memfd holding at least `stride * height`
    /// pixels, sizes within [`surface_bytes`]'s limits) and map it
    /// read-only. The descriptor is closed either way: the mapping keeps
    /// the memory.
    pub fn open(fd: Incoming, width: u32, height: u32, stride: u32) -> crate::Result<Self> {
        let bytes = surface_bytes(width, height, stride).ok_or_else(|| invalid("surface size out of range"))?;
        let view = SharedView::open(fd.fd.as_fd(), bytes, MAX_BYTES)?;
        Ok(Self { view, width, height, stride })
    }

    /// Width in pixels.
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Copy `dst.len()` pixels of row `y` starting at column `x` into
    /// `dst`. Returns `false`, copying nothing, if that span is not inside
    /// the surface.
    pub fn read_row(&self, x: u32, y: u32, dst: &mut [u32]) -> bool {
        let inside = y < self.height && (x as usize).checked_add(dst.len()).is_some_and(|e| e <= self.width as usize);
        inside && self.view.read(y as usize * self.stride as usize + x as usize, dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unix::Stream;

    #[test]
    fn size_limits() {
        assert_eq!(surface_bytes(2, 3, 2), Some(24));
        assert_eq!(surface_bytes(2, 3, 4), Some(48));
        assert_eq!(surface_bytes(0, 3, 4), None);
        assert_eq!(surface_bytes(4, 3, 2), None, "stride below the width");
        assert_eq!(surface_bytes(MAX_SIDE + 1, 1, MAX_SIDE + 1), None);
        assert_eq!(surface_bytes(MAX_SIDE, MAX_SIDE, MAX_SIDE), None, "256 MiB is over the limit");
        assert!(surface_bytes(4096, 4096, 4096).is_some());
    }

    /// A surface drawn by one end arrives at the other end, read-only and
    /// copied out; the seals keep everyone but its maker from writing it.
    #[test]
    fn surface_round_trip() {
        let (a, b) = Stream::pair().expect("socketpair");
        let mut s = Surface::new(4, 2).expect("surface");
        for (i, p) in s.pixels().iter_mut().enumerate() {
            *p = 0xff00_0000 | i as u32;
        }
        a.send(b"surface", Some(&s)).expect("send");
        let mut buf = [0u8; 16];
        let mut fds = Vec::new();
        assert_eq!(b.recv(&mut buf, &mut fds).expect("recv"), 7);
        assert_eq!(fds.len(), 1);
        // FUTURE_WRITE: the receiver cannot write the surface.
        assert!(rustix::io::write(&fds[0].fd, b"x").is_err());
        let img = SharedImage::open(fds.remove(0), 4, 2, 4).expect("open");
        let mut row = [0u32; 3];
        assert!(img.read_row(1, 1, &mut row));
        assert_eq!(row, [0xff00_0005, 0xff00_0006, 0xff00_0007]);
        assert!(!img.read_row(2, 1, &mut row), "past the right edge");
        assert!(!img.read_row(0, 2, &mut row), "past the bottom");
        // The maker still draws through its mapping; the reader sees it.
        s.pixels()[0] = 0x1234_5678;
        let mut one = [0u32; 1];
        assert!(img.read_row(0, 0, &mut one));
        assert_eq!(one[0], 0x1234_5678);
    }

    #[test]
    fn refuses_bad_surfaces() {
        let (a, b) = Stream::pair().expect("socketpair");
        let s = Surface::new(4, 2).expect("surface");
        let recv_one = |b: &Stream| {
            let mut buf = [0u8; 8];
            let mut fds = Vec::new();
            b.recv(&mut buf, &mut fds).expect("recv");
            fds.pop().expect("one descriptor")
        };
        a.send(b"x", Some(&s)).expect("send");
        assert!(SharedImage::open(recv_one(&b), 4, 3, 4).is_err(), "larger than the memfd");
        a.send(b"x", Some(&s)).expect("send");
        assert!(SharedImage::open(recv_one(&b), 5, 2, 4).is_err(), "width over the stride");
        // An unsealed memfd and a non-memfd are refused.
        let raw = rustix::fs::memfd_create("plain", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
        rustix::fs::ftruncate(&raw, 4096).expect("size");
        assert!(SharedImage::open(Incoming::new(raw), 4, 2, 4).is_err(), "no seals");
        let (r, _w) = std::io::pipe().expect("pipe");
        assert!(SharedImage::open(Incoming::new(OwnedFd::from(r)), 4, 2, 4).is_err(), "a pipe");
    }
}
