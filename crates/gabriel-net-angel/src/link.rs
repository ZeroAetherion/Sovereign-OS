// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The network link: whole Ethernet II frames in and out.
//!
//! [`FrameLink`] is all the net angel needs from a NIC. On Aetherion (v3.2.0+) it is
//! a raw lane of `/dev/aetherion-net` ([`crate::aetherion::AetherionLink`]);
//! without one the net angel serves offline ([`NoLink`]). Tests and `--selftest` use
//! [`crate::mock::SimLink`], a simulated wire.

use std::collections::VecDeque;
use std::io;
use std::net::Ipv4Addr;

use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;

/// Largest Ethernet II frame without the FCS (1500-byte MTU + 14-byte
/// header).
pub const MAX_FRAME: usize = 1514;

/// A NIC as the net angel sees it.
pub trait FrameLink {
    /// The NIC's MAC address (frames go out with it as their source).
    fn mac(&self) -> [u8; 6];
    /// Send one frame (14..=[`MAX_FRAME`] bytes).
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;
    /// The next received frame, if any (never blocks).
    fn recv(&mut self) -> Option<Vec<u8>>;
    /// Whether a frame can be sent now (a full transmit queue holds the
    /// stack's frames back instead of losing them).
    fn can_send(&mut self) -> bool {
        true
    }
    /// Hand everything queued since the last call to the NIC.
    fn flush(&mut self) {}
    /// The stack now uses `addr` (its lease), with the gateway at
    /// `gateway_mac` if known.
    fn configured(&mut self, addr: Ipv4Addr, gateway_mac: Option<[u8; 6]>) -> io::Result<()> {
        let _ = (addr, gateway_mac);
        Ok(())
    }
    /// The NIC in one line (empty if there is nothing to say).
    fn describe(&self) -> String {
        String::new()
    }
    /// What went over the link.
    fn counters(&self) -> Counters {
        Counters::default()
    }
}

/// What went over a link.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Frames received.
    pub frames_in: u64,
    /// Frames sent.
    pub frames_out: u64,
    /// Sends the kernel's blackhole dropped or refused.
    pub kernel_blocked: u64,
    /// Sends the kernel kept bouncing as busy (`EAGAIN`: the device queue
    /// stayed full) until the link gave up on them.
    pub send_busy: u64,
    /// Sends the kernel rejected (`EINVAL`, `EMSGSIZE`).
    pub send_rejected: u64,
    /// Receive slots the kernel would not take back.
    pub recycle_failed: u64,
    /// Sends a full device queue bounced and the link submitted again.
    pub send_retries: u64,
}

/// Remembered ARP senders (for the gateway's MAC).
const ARP_TABLE: usize = 16;

/// The sender of an ARP packet in an Ethernet frame.
pub fn arp_sender(frame: &[u8]) -> Option<(Ipv4Addr, [u8; 6])> {
    // Ethernet (14) + ARP: htype 1, ptype 0x0800, hlen 6, plen 4; sender
    // MAC at 22..28, sender IP at 28..32.
    if frame.len() < 42 || frame[12..14] != [0x08, 0x06] || frame[14..20] != [0, 1, 8, 0, 6, 4] {
        return None;
    }
    let mut mac = [0u8; 6];
    mac.copy_from_slice(&frame[22..28]);
    Some((Ipv4Addr::new(frame[28], frame[29], frame[30], frame[31]), mac))
}

/// No NIC (no `/dev/aetherion-net`, no Net capability, no NIC, or its raw
/// lane taken): the net angel answers every request `Offline`.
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
    arp: VecDeque<(Ipv4Addr, [u8; 6])>,
}

impl<L: FrameLink> LinkDevice<L> {
    /// Wrap `link`.
    pub fn new(link: L) -> Self {
        Self { link, dropped: 0, pending: VecDeque::new(), arp: VecDeque::new() }
    }

    /// The MAC an ARP packet last gave for `ip`.
    pub fn arp_mac(&self, ip: Ipv4Addr) -> Option<[u8; 6]> {
        self.arp.iter().rev().find(|(a, _)| *a == ip).map(|(_, m)| *m)
    }

    fn note(&mut self, frame: &[u8]) {
        if let Some((ip, mac)) = arp_sender(frame)
            && !ip.is_unspecified()
        {
            self.arp.retain(|(a, _)| *a != ip);
            if self.arp.len() == ARP_TABLE {
                self.arp.pop_front();
            }
            self.arp.push_back((ip, mac));
        }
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
        self.note(&frame);
        Some((Rx(frame), Tx { link: &mut self.link, dropped: &mut self.dropped }))
    }

    fn transmit(&mut self, _: Instant) -> Option<Self::TxToken<'_>> {
        if !self.link.can_send() {
            return None;
        }
        Some(Tx { link: &mut self.link, dropped: &mut self.dropped })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MAX_FRAME;
        caps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arp_senders() {
        let mut f = vec![0xff; 6];
        f.extend_from_slice(&[0x52, 0x55, 10, 0, 2, 2, 0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 2]);
        f.extend_from_slice(&[0x52, 0x55, 10, 0, 2, 2, 10, 0, 2, 2]);
        f.extend_from_slice(&[0; 10]);
        assert_eq!(arp_sender(&f), Some((Ipv4Addr::new(10, 0, 2, 2), [0x52, 0x55, 10, 0, 2, 2])));
        f[13] = 0x00; // IPv4, not ARP
        assert_eq!(arp_sender(&f), None);
        let mut d = LinkDevice::new(NoLink);
        f[13] = 0x06;
        d.note(&f);
        assert_eq!(d.arp_mac(Ipv4Addr::new(10, 0, 2, 2)), Some([0x52, 0x55, 10, 0, 2, 2]));
        assert_eq!(d.arp_mac(Ipv4Addr::new(10, 0, 2, 3)), None);
    }
}
