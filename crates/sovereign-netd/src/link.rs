//! The network link: whole Ethernet II frames in and out.
//!
//! [`FrameLink`] is all netd needs from a NIC. On Popcorn it will be a
//! raw-frame lane of `/dev/popcorn-net` (requested as PUI-11; v3.1.2 has
//! none, so netd runs with no link). Tests and `--selftest` use
//! [`crate::mock::SimLink`], a simulated wire.

use std::collections::VecDeque;
use std::io;

use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;

/// Largest Ethernet II frame without the FCS (1500-byte MTU + 14-byte
/// header).
pub const MAX_FRAME: usize = 1514;

/// A NIC as netd sees it.
pub trait FrameLink {
    /// The NIC's MAC address (frames go out with it as their source).
    fn mac(&self) -> [u8; 6];
    /// Send one frame (14..=[`MAX_FRAME`] bytes).
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;
    /// The next received frame, if any (never blocks).
    fn recv(&mut self) -> Option<Vec<u8>>;
}

/// No NIC at all (Popcorn v3.1.2): netd answers every request `Offline`.
#[derive(Debug, Default)]
pub struct NoLink;

impl FrameLink for NoLink {
    fn mac(&self) -> [u8; 6] {
        [0; 6]
    }

    fn send(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::NotConnected, "no network link"))
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        None
    }
}

/// smoltcp's view of a [`FrameLink`]. Frames a failed send drops are
/// counted, as a lost frame on the wire would be.
#[derive(Debug)]
pub struct LinkDevice<L> {
    /// The link.
    pub link: L,
    /// Frames smoltcp wanted to send that the link refused.
    pub dropped: u64,
    pending: VecDeque<Vec<u8>>,
}

impl<L: FrameLink> LinkDevice<L> {
    /// Wrap `link`.
    pub fn new(link: L) -> Self {
        Self { link, dropped: 0, pending: VecDeque::new() }
    }

    /// Whether a received frame is waiting.
    pub fn has_rx(&mut self) -> bool {
        if self.pending.is_empty()
            && let Some(f) = self.link.recv()
        {
            self.pending.push_back(f);
        }
        !self.pending.is_empty()
    }
}

/// A received frame.
#[derive(Debug)]
pub struct Rx(Vec<u8>);

/// Permission to send one frame.
#[derive(Debug)]
pub struct Tx<'a, L> {
    link: &'a mut L,
    dropped: &'a mut u64,
}

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl<L: FrameLink> phy::TxToken for Tx<'_, L> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = vec![0u8; len];
        let r = f(&mut frame);
        if self.link.send(&frame).is_err() {
            *self.dropped += 1;
        }
        r
    }
}

impl<L: FrameLink> Device for LinkDevice<L> {
    type RxToken<'a>
        = Rx
    where
        Self: 'a;
    type TxToken<'a>
        = Tx<'a, L>
    where
        Self: 'a;

    fn receive(&mut self, _: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        let frame = self.pending.pop_front().or_else(|| self.link.recv())?;
        Some((Rx(frame), Tx { link: &mut self.link, dropped: &mut self.dropped }))
    }

    fn transmit(&mut self, _: Instant) -> Option<Self::TxToken<'_>> {
        Some(Tx { link: &mut self.link, dropped: &mut self.dropped })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MAX_FRAME;
        caps
    }
}
