// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The real NIC: a raw lane of Aetherion's `/dev/aetherion-net` (v3.2.0+),
//! through `sovereign_sdk::net`.
//!
//! The kernel carries IPv4 and ARP frames only (the stack is built without
//! IPv6, so it never offers others), computes no checksums and answers no
//! ARP: smoltcp does all of that. Every frame is judged again by the
//! kernel's blackhole, to which the net angel adds its own deny list as TCP block
//! rules ([`mirror_policy`]).

use std::io;
use std::net::Ipv4Addr;

use sovereign_sdk::net::{NetDevice, NicInfo, RawLane, Rule};

use crate::link::{Counters, FrameLink};
use crate::policy;

/// A raw lane as the net angel's link.
#[derive(Debug)]
pub struct AetherionLink {
    lane: RawLane,
    nic: NicInfo,
    /// The first lane failure (a corrupt ring), reported once.
    broken: Option<String>,
}

impl AetherionLink {
    /// Open a raw lane on `nic`.
    pub fn open(dev: &NetDevice, nic: &NicInfo) -> io::Result<Self> {
        Ok(Self { lane: dev.open_raw(nic.nic)?, nic: nic.clone(), broken: None })
    }

    /// The lane (to wait on it).
    pub fn lane(&self) -> &RawLane {
        &self.lane
    }

    /// The NIC.
    pub fn nic(&self) -> &NicInfo {
        &self.nic
    }

    /// A lane failure, once.
    pub fn take_failure(&mut self) -> Option<String> {
        self.broken.take()
    }
}

impl FrameLink for AetherionLink {
    fn mac(&self) -> [u8; 6] {
        self.lane.mac()
    }

    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.lane.send(frame)
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        match self.lane.recv() {
            Ok(f) => f,
            Err(e) => {
                if self.broken.is_none() {
                    self.broken = Some(e.to_string());
                }
                None
            }
        }
    }

    fn can_send(&mut self) -> bool {
        self.lane.can_send()
    }

    fn flush(&mut self) {
        if let Err(e) = self.lane.flush()
            && self.broken.is_none()
        {
            self.broken = Some(format!("ENTER: {e}"));
        }
    }

    fn configured(&mut self, addr: Ipv4Addr, gateway_mac: Option<[u8; 6]>) -> io::Result<()> {
        self.lane.set_ipv4(addr, gateway_mac)
    }

    fn describe(&self) -> String {
        self.nic.to_string()
    }

    fn counters(&self) -> Counters {
        let s = self.lane.stats();
        Counters {
            frames_in: s.received,
            frames_out: s.sent,
            kernel_blocked: s.blocked,
            send_busy: s.busy,
            send_rejected: s.failed,
            recycle_failed: s.recycle_failed,
            send_retries: s.retried,
        }
    }
}

/// Pick the NIC to use: the first with its link up, else the first.
pub fn choose(nics: &[NicInfo]) -> Option<&NicInfo> {
    nics.iter().find(|n| n.link_up).or_else(|| nics.first())
}

/// The net angel's deny list as Ring-0 rules: outbound TCP to each denied network
/// (TCP only: DHCP's broadcast to 255.255.255.255 must still leave).
pub fn deny_rules() -> Vec<Rule> {
    policy::deny_nets().iter().map(|(net, prefix)| Rule::block_out(6, (*net, *prefix), (0, u16::MAX))).collect()
}

/// Add [`deny_rules`] to the kernel's table (skipping any already there
/// from an earlier run). Returns (rules in the table, built-in, added now).
pub fn mirror_policy(dev: &NetDevice) -> io::Result<(usize, usize, usize)> {
    let table = dev.policy()?;
    let mut added = 0;
    for r in deny_rules() {
        if table.iter().any(|t| t.user && t.same_match(&r)) {
            continue;
        }
        dev.policy_add(&r, false)?;
        added += 1;
    }
    let table = dev.policy()?;
    Ok((table.len(), table.iter().filter(|r| r.builtin).count(), added))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nic(n: u32, up: bool) -> NicInfo {
        NicInfo {
            nic: n,
            link_up: up,
            raw_open: false,
            mac: [0x52, 0x54, 0, 0, 0, n as u8],
            mtu: 1500,
            speed_mbps: 0,
            ipv4: Ipv4Addr::new(10, 77, 0, n as u8 + 1),
            driver: "virtio-net".into(),
        }
    }

    #[test]
    fn nic_choice_and_rules() {
        assert_eq!(choose(&[]), None);
        assert_eq!(choose(&[nic(0, false), nic(1, true)]).map(|n| n.nic), Some(1));
        assert_eq!(choose(&[nic(0, false), nic(1, false)]).map(|n| n.nic), Some(0));
        let rules = deny_rules();
        assert!(!rules.is_empty());
        assert!(rules.iter().all(|r| r.block && r.proto == 6 && r.ports == (0, u16::MAX)));
        assert!(rules.iter().any(|r| r.remote == (Ipv4Addr::new(127, 0, 0, 0), 8)));
    }
}
