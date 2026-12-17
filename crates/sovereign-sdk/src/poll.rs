// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Waiting on several event sources at once (`epoll`).
//!
//! Sources are SDK types ([`crate::drm::Card`], [`crate::evdev::Device`],
//! [`crate::unix::Listener`], [`crate::unix::Stream`], ...) or the standard
//! library's `AF_INET` sockets, registered with a
//! caller-chosen token; [`Poller::wait`] returns the tokens that are ready
//! (readable, or writable for sources watched with
//! [`Poller::watch_writable`]). The trait that yields a source's file
//! descriptor is sealed, so the SDK never hands descriptors out.

use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use rustix::event::epoll;

pub(crate) mod sealed {
    use std::os::fd::BorrowedFd;

    /// Implemented by SDK types only.
    pub trait Source {
        /// The descriptor epoll watches.
        fn source_fd(&self) -> BorrowedFd<'_>;
    }
}

/// Something a [`Poller`] can watch for readability.
pub trait Pollable: sealed::Source {}

// The standard library's sockets already own their descriptors in the
// open; watching them hands nothing out.
impl sealed::Source for std::net::UdpSocket {
    fn source_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.as_fd()
    }
}
impl Pollable for std::net::UdpSocket {}
impl sealed::Source for std::net::TcpListener {
    fn source_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.as_fd()
    }
}
impl Pollable for std::net::TcpListener {}
impl sealed::Source for std::net::TcpStream {
    fn source_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.as_fd()
    }
}
impl Pollable for std::net::TcpStream {}

/// An epoll instance.
pub struct Poller {
    ep: OwnedFd,
    events: Vec<epoll::Event>,
}

impl std::fmt::Debug for Poller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Poller").field("ep", &self.ep).finish_non_exhaustive()
    }
}

impl Poller {
    /// A new, empty poller.
    pub fn new() -> crate::Result<Self> {
        let ep = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        Ok(Self { ep, events: Vec::with_capacity(32) })
    }

    /// Watch `source` for readability, reported as `token`.
    pub fn add(&self, source: &impl Pollable, token: u64) -> crate::Result<()> {
        epoll::add(&self.ep, source.source_fd(), epoll::EventData::new_u64(token), epoll::EventFlags::IN)?;
        Ok(())
    }

    /// Watch `source` (already added as `token`) for writability too, or
    /// stop doing so.
    pub fn watch_writable(&self, source: &impl Pollable, token: u64, on: bool) -> crate::Result<()> {
        let mut flags = epoll::EventFlags::IN;
        if on {
            flags |= epoll::EventFlags::OUT;
        }
        epoll::modify(&self.ep, source.source_fd(), epoll::EventData::new_u64(token), flags)?;
        Ok(())
    }

    /// Stop watching `source`.
    pub fn remove(&self, source: &impl Pollable) -> crate::Result<()> {
        epoll::delete(&self.ep, source.source_fd())?;
        Ok(())
    }

    /// Wait until a source is readable or `timeout` passes (`None`: no
    /// limit). Returns the ready tokens (empty on timeout).
    pub fn wait(&mut self, timeout: Option<Duration>) -> crate::Result<Vec<u64>> {
        let ts = timeout.map(|t| rustix::event::Timespec {
            tv_sec: i64::try_from(t.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(t.subsec_nanos()),
        });
        self.events.clear();
        loop {
            match epoll::wait(self.ep.as_fd(), rustix::buffer::spare_capacity(&mut self.events), ts.as_ref()) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self.events.iter().map(|e| e.data.u64()).collect())
    }
}
