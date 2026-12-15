// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `AF_UNIX` stream sockets with surface passing (`SCM_RIGHTS`), the
//! transport of the compositor protocol (`sovereign-wire`).
//!
//! * [`Listener`] binds an **abstract** name (no file on the volume, gone
//!   with the socket) and accepts non-blocking [`Stream`]s.
//! * [`Stream::send`] sends bytes and optionally one [`Surface`]'s memfd
//!   with them; [`Stream::recv`] returns bytes and every descriptor that
//!   came with them as opaque [`Incoming`] values (at most [`MAX_FDS`] per
//!   call: the kernel closes the excess).
//!
//! Aetherion v3.1.1 limits (as on Linux, or tighter): a stream direction
//! holds 256 KiB, a send takes what fits, and a read never merges bytes
//! across a later segment that carries descriptors, so a descriptor
//! arrives with the first byte it was sent with. Writes to a closed peer
//! fail with `EPIPE` (sent with `MSG_NOSIGNAL`, so the host never raises
//! `SIGPIPE` either).

use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage,
    SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};

use crate::poll::{Pollable, sealed};
use crate::shm::{Incoming, Surface};

/// Most descriptors one [`Stream::recv`] takes.
pub const MAX_FDS: usize = 4;

fn retry<T>(mut f: impl FnMut() -> rustix::io::Result<T>) -> crate::Result<T> {
    loop {
        match f() {
            Err(rustix::io::Errno::INTR) => continue,
            r => return r.map_err(Into::into),
        }
    }
}

fn would_block(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::WouldBlock
}

/// A listening socket at an abstract name.
pub struct Listener {
    fd: OwnedFd,
    name: String,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Listener(@{})", self.name)
    }
}

impl Listener {
    /// Listen at the abstract name `name` (non-blocking). Fails with
    /// `AddrInUse` while another socket holds the name.
    pub fn bind(name: &str) -> crate::Result<Self> {
        let fd = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        let addr = SocketAddrUnix::new_abstract_name(name.as_bytes())?;
        rustix::net::bind(&fd, &addr)?;
        rustix::net::listen(&fd, 16)?;
        Ok(Self { fd, name: name.to_string() })
    }

    /// The next pending connection, non-blocking, if any.
    pub fn accept(&self) -> crate::Result<Option<Stream>> {
        match retry(|| rustix::net::accept_with(&self.fd, SocketFlags::CLOEXEC | SocketFlags::NONBLOCK)) {
            Ok(fd) => Ok(Some(Stream { fd })),
            Err(e) if would_block(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl sealed::Source for Listener {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
impl Pollable for Listener {}

/// A connected stream socket.
pub struct Stream {
    fd: OwnedFd,
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream").field("fd", &self.fd).finish()
    }
}

impl Stream {
    /// Connect (blocking) to the abstract name `name`.
    pub fn connect(name: &str) -> crate::Result<Self> {
        let fd = rustix::net::socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
        let addr = SocketAddrUnix::new_abstract_name(name.as_bytes())?;
        retry(|| rustix::net::connect(&fd, &addr))?;
        Ok(Self { fd })
    }

    /// A connected pair (blocking), for tests and in-process use.
    pub fn pair() -> crate::Result<(Self, Self)> {
        let (a, b) = rustix::net::socketpair(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)?;
        Ok((Self { fd: a }, Self { fd: b }))
    }

    /// Make `send` and `recv` fail with `WouldBlock` instead of waiting.
    pub fn set_nonblocking(&self, on: bool) -> crate::Result<()> {
        rustix::io::ioctl_fionbio(&self.fd, on)?;
        Ok(())
    }

    /// Send (a prefix of) `bytes`, with `surface`'s memfd attached to the
    /// first byte. Returns how many bytes went; the surface went with them
    /// if that is more than 0.
    pub fn send(&self, bytes: &[u8], surface: Option<&Surface>) -> crate::Result<usize> {
        let iov = [IoSlice::new(bytes)];
        let fds: Vec<BorrowedFd<'_>> = surface.iter().map(|s| s.fd()).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        retry(|| {
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(rustix::io::Errno::NOBUFS);
            }
            rustix::net::sendmsg(&self.fd, &iov, &mut control, SendFlags::NOSIGNAL)
        })
    }

    /// Send (a prefix of) `bytes` with an open file's descriptor attached
    /// (for tools that check how a peer treats descriptors that are not
    /// surfaces).
    pub fn send_file(&self, bytes: &[u8], file: &std::fs::File) -> crate::Result<usize> {
        let iov = [IoSlice::new(bytes)];
        let fds = [file.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        retry(|| {
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(rustix::io::Errno::NOBUFS);
            }
            rustix::net::sendmsg(&self.fd, &iov, &mut control, SendFlags::NOSIGNAL)
        })
    }

    /// Receive up to `buf.len()` bytes; descriptors that came with them are
    /// appended to `fds`. 0 means the peer closed.
    pub fn recv(&self, buf: &mut [u8], fds: &mut Vec<Incoming>) -> crate::Result<usize> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let n = {
            let mut iov = [IoSliceMut::new(buf)];
            retry(|| rustix::net::recvmsg(&self.fd, &mut iov, &mut control, RecvFlags::CMSG_CLOEXEC))?.bytes
        };
        for msg in control.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = msg {
                fds.extend(received.map(Incoming::new));
            }
        }
        Ok(n)
    }

    /// Stop sending: the peer reads end-of-stream once it has read what
    /// was sent before; this side can still receive.
    pub fn shutdown_write(&self) -> crate::Result<()> {
        retry(|| rustix::net::shutdown(&self.fd, rustix::net::Shutdown::Write))
    }

    /// The peer's process id (`SO_PEERCRED`), if known.
    pub fn peer_pid(&self) -> Option<u32> {
        let cred = rustix::net::sockopt::socket_peercred(&self.fd).ok()?;
        u32::try_from(cred.pid.as_raw_nonzero().get()).ok()
    }
}

/// Plain byte streams (no descriptors): a descriptor that arrives anyway
/// is closed at once.
impl std::io::Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut fds = Vec::new();
        self.recv(buf, &mut fds)
    }
}

impl std::io::Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.send(buf, None)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl std::io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        (&*self).read(buf)
    }
}

impl std::io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        (&*self).write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl sealed::Source for Stream {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}
impl Pollable for Stream {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_accepts_and_streams_carry_bytes() {
        let name = format!("sovereign-sdk-test-{}", std::process::id());
        let l = Listener::bind(&name).expect("bind");
        assert!(l.accept().expect("accept").is_none(), "nothing pending");
        assert!(Listener::bind(&name).is_err(), "name taken");
        let c = Stream::connect(&name).expect("connect");
        let s = l.accept().expect("accept").expect("pending connection");
        assert_eq!(s.peer_pid(), Some(std::process::id()));
        {
            use std::io::{Read, Write};
            let (mut a, mut b) = Stream::pair().expect("pair");
            a.write_all(b"io").expect("write");
            a.shutdown_write().expect("shutdown");
            let mut got = Vec::new();
            b.read_to_end(&mut got).expect("read to the end");
            assert_eq!(got, b"io");
            b.write_all(b"back").expect("the other direction stays open");
            let mut four = [0u8; 4];
            a.read_exact(&mut four).expect("read");
            assert_eq!(&four, b"back");
        }
        assert_eq!(c.send(b"hello", None).expect("send"), 5);
        let mut buf = [0u8; 8];
        let mut fds = Vec::new();
        assert_eq!(s.recv(&mut buf, &mut fds).expect("recv"), 5);
        assert_eq!(&buf[..5], b"hello");
        assert!(fds.is_empty());
        // Non-blocking: nothing to read is WouldBlock, a closed peer is 0.
        let e = s.recv(&mut buf, &mut fds).expect_err("would block");
        assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
        drop(c);
        // Another test thread's fork may hold a copy of `c` until its child
        // execs, so the end of file can lag the drop by a moment.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let n = loop {
            match s.recv(&mut buf, &mut fds) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                r => break r.expect("eof"),
            }
        };
        assert_eq!(n, 0);
        assert!(s.send(b"x", None).is_err(), "EPIPE, no SIGPIPE");
    }
}
