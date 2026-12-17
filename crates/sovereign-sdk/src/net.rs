// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-net` (Aetherion v3.2.0+): NIC information, raw Ethernet
//! lanes for a user-space TCP/IP stack, and the kernel's blackhole policy.
//!
//! Written from Aetherion's `docs/abi/aetherion-net.md` (no Aetherion crate is
//! linked). A [`RawLane`] sends and receives whole Ethernet II frames
//! (IPv4 and ARP only; the kernel refuses anything else with `EPERM`)
//! through shared rings; the kernel computes no checksums and answers no
//! ARP. Policy rules can only be added as *block* rules and only rules
//! added from Ring 3 can be removed: the kernel's built-in telemetry
//! blackhole always stays.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsFd, OwnedFd};

use rustix::fs::{Mode, OFlags, open};

use crate::sys::net as sys;

/// The device.
pub const DEVICE: &str = "/dev/aetherion-net";

/// `STATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetStatus {
    /// NICs the kernel drives (indices `0 .. nics`).
    pub nics: u32,
    /// Lanes open system-wide.
    pub streams: u64,
    /// Packets the blackhole dropped since boot.
    pub blocked: u64,
}

/// A NIC (`NIC_INFO`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NicInfo {
    /// Its index.
    pub nic: u32,
    /// Link up.
    pub link_up: bool,
    /// A raw lane is open on it.
    pub raw_open: bool,
    /// MAC address.
    pub mac: [u8; 6],
    /// IP MTU.
    pub mtu: u16,
    /// Link speed, 0 if unknown.
    pub speed_mbps: u32,
    /// The NIC's current mesh address.
    pub ipv4: Ipv4Addr,
    /// Driver (`virtio-net`, `rtl8125`).
    pub driver: String,
}

/// A MAC address as `aa:bb:cc:dd:ee:ff`.
pub fn mac_string(m: &[u8; 6]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

impl fmt::Display for NicInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}, link {}, mtu {}",
            self.driver,
            mac_string(&self.mac),
            if self.link_up { "up" } else { "down" },
            self.mtu
        )?;
        if self.speed_mbps > 0 {
            write!(f, ", {} Mb/s", self.speed_mbps)?;
        }
        Ok(())
    }
}

/// Direction a rule applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Frames this machine sends.
    Out,
    /// Frames it receives.
    In,
    /// Both.
    Both,
}

/// A blackhole rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The kernel's id (out).
    pub id: u32,
    /// Direction.
    pub dir: Direction,
    /// Block (`true`) or allow (only the kernel's own rules allow).
    pub block: bool,
    /// IP protocol (6 TCP, 17 UDP, 1 ICMP), 0 = any.
    pub proto: u8,
    /// Remote network and prefix length (0 = any address).
    pub remote: (Ipv4Addr, u8),
    /// Remote port range, inclusive.
    pub ports: (u16, u16),
    /// Payload substring (ASCII, case-insensitive), at most 64 bytes.
    pub pattern: Vec<u8>,
    /// A built-in rule (never removable).
    pub builtin: bool,
    /// Added from Ring 3.
    pub user: bool,
    /// Packets it decided.
    pub hits: u64,
}

impl fmt::Display for Rule {
    /// `#7 out block tcp 127.0.0.0/8 ports 0-65535, user, 0 hits`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let dir = match self.dir {
            Direction::Out => "out",
            Direction::In => "in",
            Direction::Both => "in+out",
        };
        let proto = match self.proto {
            0 => "any".to_string(),
            1 => "icmp".to_string(),
            6 => "tcp".to_string(),
            17 => "udp".to_string(),
            p => format!("proto {p}"),
        };
        write!(f, "#{} {dir} {} {proto}", self.id, if self.block { "block" } else { "allow" })?;
        if self.remote.1 > 0 {
            write!(f, " {}/{}", self.remote.0, self.remote.1)?;
        }
        if self.ports.0 == self.ports.1 {
            write!(f, " port {}", self.ports.0)?;
        } else if self.ports != (0, u16::MAX) {
            write!(f, " ports {}-{}", self.ports.0, self.ports.1)?;
        }
        if !self.pattern.is_empty() {
            write!(f, " payload {:?}", String::from_utf8_lossy(&self.pattern))?;
        }
        let who = if self.builtin {
            "built-in"
        } else if self.user {
            "user"
        } else {
            "kernel"
        };
        write!(f, ", {who}, {} hits", self.hits)
    }
}

impl Rule {
    /// A block rule for `proto` traffic to `remote` on `ports`, outbound.
    pub fn block_out(proto: u8, remote: (Ipv4Addr, u8), ports: (u16, u16)) -> Self {
        Self {
            id: 0,
            dir: Direction::Out,
            block: true,
            proto,
            remote,
            ports,
            pattern: Vec::new(),
            builtin: false,
            user: false,
            hits: 0,
        }
    }

    /// Whether `other` matches on everything a caller sets (not id, flags
    /// or hits).
    pub fn same_match(&self, other: &Self) -> bool {
        self.dir == other.dir
            && self.block == other.block
            && self.proto == other.proto
            && self.remote == other.remote
            && self.ports == other.ports
            && self.pattern == other.pattern
    }

    fn encode(&self) -> io::Result<[u8; sys::RULE_BYTES]> {
        if self.pattern.len() > 64 || self.remote.1 > 32 || self.ports.0 > self.ports.1 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "rule out of range"));
        }
        let mut r = [0u8; sys::RULE_BYTES];
        r[4] = match self.dir {
            Direction::Out => 0,
            Direction::In => 1,
            Direction::Both => 2,
        };
        r[5] = u8::from(self.block);
        r[6] = self.proto;
        r[7] = self.remote.1;
        r[8..12].copy_from_slice(&self.remote.0.octets());
        r[12..14].copy_from_slice(&self.ports.0.to_le_bytes());
        r[14..16].copy_from_slice(&self.ports.1.to_le_bytes());
        r[20..24].copy_from_slice(&(self.pattern.len() as u32).to_le_bytes());
        r[32..32 + self.pattern.len()].copy_from_slice(&self.pattern);
        Ok(r)
    }

    fn decode(r: &[u8; sys::RULE_BYTES]) -> Self {
        let u32_at = |o: usize| u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let mut hits = [0u8; 8];
        hits.copy_from_slice(&r[24..32]);
        let plen = (u32_at(20) as usize).min(64);
        let flags = u32_at(16);
        Self {
            id: u32_at(0),
            dir: match r[4] {
                0 => Direction::Out,
                1 => Direction::In,
                _ => Direction::Both,
            },
            block: r[5] == 1,
            proto: r[6],
            remote: (Ipv4Addr::new(r[8], r[9], r[10], r[11]), r[7]),
            ports: (u16::from_le_bytes([r[12], r[13]]), u16::from_le_bytes([r[14], r[15]])),
            pattern: r[32..32 + plen].to_vec(),
            builtin: flags & 2 != 0,
            user: flags & 4 != 0,
            hits: u64::from_le_bytes(hits),
        }
    }
}

/// `/dev/aetherion-net`, opened.
#[derive(Debug)]
pub struct NetDevice {
    fd: OwnedFd,
}

impl NetDevice {
    /// Open the device (`ENODEV`: this process has no Net capability, or
    /// the kernel predates v3.2.0's raw lanes).
    pub fn open() -> io::Result<Self> {
        let fd = open(DEVICE, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())?;
        Ok(Self { fd })
    }

    /// `STATUS`.
    pub fn status(&self) -> io::Result<NetStatus> {
        let [nics, streams, blocked] = sys::status(self.fd.as_fd())?;
        Ok(NetStatus { nics: u32::try_from(nics).unwrap_or(u32::MAX), streams, blocked })
    }

    /// `NIC_INFO` for NIC `nic`.
    pub fn nic(&self, nic: u32) -> io::Result<NicInfo> {
        let r = sys::nic_info(self.fd.as_fd(), nic)?;
        let flags = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&r[8..14]);
        let end = r[24..40].iter().position(|b| *b == 0).unwrap_or(16);
        Ok(NicInfo {
            nic,
            link_up: flags & 1 != 0,
            raw_open: flags & 2 != 0,
            mac,
            mtu: u16::from_le_bytes([r[14], r[15]]),
            speed_mbps: u32::from_le_bytes([r[16], r[17], r[18], r[19]]),
            ipv4: Ipv4Addr::new(r[20], r[21], r[22], r[23]),
            driver: String::from_utf8_lossy(&r[24..24 + end]).into_owned(),
        })
    }

    /// Every NIC.
    pub fn nics(&self) -> io::Result<Vec<NicInfo>> {
        (0..self.status()?.nics.min(16)).map(|n| self.nic(n)).collect()
    }

    /// Open a raw lane on NIC `nic` (`EBUSY`: one is already open there).
    pub fn open_raw(&self, nic: u32) -> io::Result<RawLane> {
        let info = self.nic(nic)?;
        let fd = sys::open_raw(self.fd.as_fd(), nic)?;
        let geo = sys::Geometry::decode(&sys::lane_info(fd.as_fd())?)?;
        let mem = sys::LaneMem::map(fd.as_fd(), geo)?;
        let free_tx = (0..mem.tx_slots()).rev().collect();
        let slots = mem.tx_slots();
        Ok(RawLane {
            fd,
            mem,
            mac: info.mac,
            free_tx,
            tx_len: vec![0; slots],
            tx_tries: vec![0; slots],
            retry: VecDeque::new(),
            recycle: VecDeque::new(),
            rx: VecDeque::new(),
            entered: true,
            stats: LaneStats::default(),
        })
    }

    /// Add a block rule; its id.
    pub fn policy_add(&self, rule: &Rule, first: bool) -> io::Result<u32> {
        let mut r = rule.encode()?;
        if first {
            r[16] = 1;
        }
        sys::policy_add(self.fd.as_fd(), &mut r)?;
        Ok(Rule::decode(&r).id)
    }

    /// Remove a rule added from Ring 3.
    pub fn policy_del(&self, id: u32) -> io::Result<()> {
        sys::policy_del(self.fd.as_fd(), u64::from(id))
    }

    /// The rules in evaluation order.
    pub fn policy(&self) -> io::Result<Vec<Rule>> {
        let (recs, _) = sys::policy_list(self.fd.as_fd())?;
        Ok(recs.iter().map(Rule::decode).collect())
    }
}

/// What a lane has done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaneStats {
    /// Frames the kernel accepted for sending.
    pub sent: u64,
    /// Frames received.
    pub received: u64,
    /// Sends the policy or filter dropped, or the kernel refused for their
    /// kind (`EPERM`).
    pub blocked: u64,
    /// Sends dropped because the device queue stayed full (`EAGAIN`
    /// [`MAX_SEND_TRIES`] times).
    pub busy: u64,
    /// Sends the full device queue bounced (`EAGAIN`) and the lane
    /// submitted again, as the ABI asks ("submit again later").
    pub retried: u64,
    /// Sends the kernel rejected (`EINVAL`, `EMSGSIZE`, any other error).
    pub failed: u64,
    /// Receive slots the kernel would not take back (no send was lost).
    pub recycle_failed: u64,
}

/// A raw Ethernet lane on one NIC.
pub struct RawLane {
    fd: OwnedFd,
    mem: sys::LaneMem,
    mac: [u8; 6],
    free_tx: Vec<usize>,
    /// Each transmit slot's frame length and submissions so far.
    tx_len: Vec<u32>,
    tx_tries: Vec<u8>,
    /// Slots whose send came back `EAGAIN`, to submit again at the next
    /// flush (the frame is still in the slot).
    retry: VecDeque<usize>,
    recycle: VecDeque<usize>,
    rx: VecDeque<Vec<u8>>,
    entered: bool,
    stats: LaneStats,
}

/// How many times one frame is submitted while the device queue is full
/// before it counts as lost (TCP sends it again later; ARP and DHCP retry).
pub const MAX_SEND_TRIES: u8 = 32;

impl fmt::Debug for RawLane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawLane").field("mac", &mac_string(&self.mac)).field("stats", &self.stats).finish()
    }
}

/// Bit 63 of a completion's user data: a received frame.
const RECEIVE: u64 = 1 << 63;
/// Bit 62 of our user data: an `OP_RECYCLE` (which completes only on error).
const RECYCLE: u64 = 1 << 62;
const OP_SEND: u16 = 1;
const OP_RECYCLE: u16 = 2;
/// Errno values (x86-64 Linux).
const EPERM: i64 = 1;
const EAGAIN: i64 = 11;

impl RawLane {
    /// The NIC's MAC (frames must go out with it as their source).
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// The kernel's id of this lane.
    pub fn stream(&self) -> u64 {
        self.mem.geometry().stream
    }

    /// What the lane has done so far.
    pub fn stats(&self) -> LaneStats {
        self.stats
    }

    /// Whether a frame can be queued now.
    pub fn can_send(&mut self) -> bool {
        let _ = self.reap();
        !self.free_tx.is_empty()
    }

    /// Queue one Ethernet II frame (14..=1514 bytes, source MAC = the
    /// NIC's). `WouldBlock`: no free transmit slot or submission entry yet.
    /// The kernel's verdict arrives later and is counted in [`Self::stats`].
    pub fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if !(14..=1514).contains(&frame.len()) || frame[6..12] != self.mac {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an Ethernet frame from this NIC"));
        }
        self.reap()?;
        let Some(slot) = self.free_tx.pop() else { return Err(io::ErrorKind::WouldBlock.into()) };
        self.mem.write_tx(slot, frame);
        self.tx_len[slot] = frame.len() as u32;
        self.tx_tries[slot] = 1;
        if !self.submit_send(slot) {
            self.free_tx.push(slot);
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }

    /// Submit the frame in transmit slot `slot`; false: no submission
    /// entry free.
    fn submit_send(&mut self, slot: usize) -> bool {
        let s = sys::Submission { opcode: OP_SEND, len: self.tx_len[slot], user_data: slot as u64, slot: slot as u64 };
        if !self.mem.submit(s) {
            return false;
        }
        self.entered = false;
        true
    }

    /// The next received frame, if any (never blocks).
    pub fn recv(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.rx.is_empty() {
            self.reap()?;
        }
        Ok(self.rx.pop_front())
    }

    /// Wake the kernel's data plane if anything was submitted since the
    /// last call.
    pub fn flush(&mut self) -> io::Result<()> {
        self.give_back();
        // Bounced sends go again here, not as their completion is reaped:
        // the device queue drains between two flushes.
        while let Some(&slot) = self.retry.front() {
            if !self.submit_send(slot) {
                break;
            }
            self.retry.pop_front();
        }
        if !self.entered {
            sys::enter(self.fd.as_fd())?;
            self.entered = true;
        }
        Ok(())
    }

    /// Tell the kernel the address this NIC now uses (the DHCP lease) and
    /// the gateway's MAC (zero: none).
    pub fn set_ipv4(&self, addr: Ipv4Addr, gateway_mac: Option<[u8; 6]>) -> io::Result<()> {
        sys::set_ipv4(self.fd.as_fd(), addr.octets(), gateway_mac.unwrap_or([0; 6]))
    }

    fn give_back(&mut self) {
        while let Some(&slot) = self.recycle.front() {
            let s = sys::Submission { opcode: OP_RECYCLE, len: 0, user_data: RECYCLE | slot as u64, slot: slot as u64 };
            if !self.mem.submit(s) {
                break;
            }
            self.recycle.pop_front();
            self.entered = false;
        }
    }

    /// Drain the completion queue: received frames are copied out and their
    /// slots queued for recycling; finished sends free their slots.
    fn reap(&mut self) -> io::Result<()> {
        while let Some((user_data, result)) = self.mem.complete()? {
            if user_data & RECEIVE != 0 {
                let slot = (user_data & 0xffff) as usize;
                let len = usize::try_from(result).unwrap_or(0);
                if result >= 14
                    && let Some(f) = self.mem.read_rx(slot, sys::RX_FRAME, len)
                {
                    self.stats.received += 1;
                    self.rx.push_back(f);
                }
                if slot < self.mem.rx_slots() {
                    self.recycle.push_back(slot);
                }
                continue;
            }
            if user_data & RECYCLE != 0 {
                // A recycle failed (a bad slot: never ours to lose).
                self.stats.recycle_failed += 1;
                continue;
            }
            // A send finished: our user data is its slot, free again
            // (unless the full device queue bounced it: then it goes again).
            let slot = user_data as usize;
            if result == -EAGAIN
                && slot < self.mem.tx_slots()
                && self.tx_tries[slot] < MAX_SEND_TRIES
                && !self.retry.contains(&slot)
            {
                self.tx_tries[slot] += 1;
                self.stats.retried += 1;
                self.retry.push_back(slot);
                continue;
            }
            match result {
                r if r >= 0 => self.stats.sent += 1,
                r if r == -EPERM => self.stats.blocked += 1,
                r if r == -EAGAIN => self.stats.busy += 1,
                _ => self.stats.failed += 1,
            }
            if slot < self.mem.tx_slots() && !self.free_tx.contains(&slot) {
                self.free_tx.push(slot);
            }
        }
        self.give_back();
        Ok(())
    }
}

impl crate::poll::sealed::Source for RawLane {
    fn source_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl crate::poll::Pollable for RawLane {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_round_trip() {
        let mut r = Rule::block_out(6, (Ipv4Addr::new(127, 0, 0, 0), 8), (0, 65535));
        r.pattern = b"telemetry".to_vec();
        let enc = r.encode().expect("encode");
        assert_eq!(enc[5], 1);
        assert_eq!(&enc[8..12], &[127, 0, 0, 0]);
        let back = Rule::decode(&enc);
        assert!(back.same_match(&r));
        let mut bad = r.clone();
        bad.ports = (10, 1);
        assert!(bad.encode().is_err());
        assert_eq!(mac_string(&[0x52, 0x54, 0, 0x12, 0x34, 0x56]), "52:54:00:12:34:56");
    }
}
