// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The TCP/IP stack: smoltcp over a [`FrameLink`], configured by DHCPv4,
//! resolving through the leased DNS servers, with the [`Policy`] checked
//! before any query or connection leaves.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::Ipv4Addr;
use std::time::Duration;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, dns, tcp};
use smoltcp::time::Instant;
use smoltcp::wire::{DnsQueryType, EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Cidr};
use sovereign_net::{ErrorKind, LinkState, Status};

use crate::link::{FrameLink, LinkDevice};
use crate::policy::Policy;

/// Most TCP connections at once.
pub const MAX_TCP: usize = 32;
/// Each direction's TCP buffer.
const TCP_BUFFER: usize = 64 << 10;
/// Most DNS lookups at once.
const MAX_QUERIES: usize = 8;
/// First local port for outgoing connections.
const FIRST_PORT: u16 = 49152;
/// The largest UDP payload a DNS query may advertise. Aetherion's mesh
/// drops IPv4 fragments before any lane sees them (`power-net-mesh`
/// `proto::classify`), so an answer larger than one frame never arrives;
/// 1232 (DNS Flag Day 2020) fits any path with an MTU of 1280. smoltcp
/// 0.14's queries carry no EDNS0 OPT record, so servers answer in at most
/// the classic 512 bytes ([`dns_udp_payload`]); an OPT added later must
/// advertise no more than this (`selftest` checks every query on the wire).
pub const DNS_UDP_PAYLOAD_MAX: u16 = 1232;

/// The UDP payload size a DNS query advertises: its EDNS0 OPT record's
/// CLASS (RFC 6891, at least 512), or 512 without one (RFC 1035). `None`: not
/// a well-formed query (truncated, a response, two OPT records, compressed
/// names out of bounds).
pub fn dns_udp_payload(msg: &[u8]) -> Option<u16> {
    let be16 = |i: usize| Some(u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]));
    // Past a (possibly compressed) name at `i`.
    let skip_name = |mut i: usize| -> Option<usize> {
        loop {
            let n = *msg.get(i)?;
            match n {
                0 => return Some(i + 1),
                0xc0.. => return msg.get(i + 1).map(|_| i + 2),
                1..=63 => i += 1 + usize::from(n),
                _ => return None,
            }
        }
    };
    if msg.len() < 12 || msg[2] & 0x80 != 0 {
        return None;
    }
    let (qd, an, ns, ar) = (be16(4)?, be16(6)?, be16(8)?, be16(10)?);
    let mut i = 12;
    for _ in 0..qd {
        i = skip_name(i)? + 4;
    }
    let mut opt = None;
    for r in 0..u32::from(an) + u32::from(ns) + u32::from(ar) {
        i = skip_name(i)?;
        let (type_, class, len) = (be16(i)?, be16(i + 2)?, be16(i + 8)?);
        i += 10 + usize::from(len);
        if type_ == 41 {
            if r < u32::from(an) + u32::from(ns) || opt.is_some() {
                return None;
            }
            opt = Some(class.max(512));
        }
    }
    (i <= msg.len()).then_some(opt.unwrap_or(512))
}

/// A refusal or failure: why, and detail for people.
pub type Refusal = (ErrorKind, String);

/// The DHCP configuration in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    /// Address and prefix.
    pub address: Ipv4Cidr,
    /// Default gateway.
    pub gateway: Option<Ipv4Addr>,
    /// DNS servers.
    pub dns: Vec<Ipv4Addr>,
}

/// A name lookup in progress or already answered.
pub enum Lookup {
    /// Answered without asking (a dotted address).
    Done(Vec<Ipv4Addr>),
    /// Asked a DNS server.
    Pending(dns::QueryHandle),
}

impl std::fmt::Debug for Lookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done(a) => f.debug_tuple("Done").field(a).finish(),
            Self::Pending(_) => f.write_str("Pending"),
        }
    }
}

/// The stack.
pub struct Stack<L: FrameLink> {
    device: LinkDevice<L>,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: SocketHandle,
    tcp: Vec<SocketHandle>,
    lease: Option<Lease>,
    policy: Policy,
    blocked: u32,
    next_port: u16,
    epoch: std::time::Instant,
    log: Vec<String>,
    /// What the link was last told (`configured`).
    announced: Option<(Ipv4Addr, Option<[u8; 6]>)>,
}

impl<L: FrameLink> std::fmt::Debug for Stack<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stack").field("lease", &self.lease).field("tcp", &self.tcp.len()).finish()
    }
}

/// A seed from std's per-process random keys (`getrandom` underneath).
fn random_u64() -> u64 {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(0x5eed);
    h.finish()
}

impl<L: FrameLink> Stack<L> {
    /// A stack on `link`, asking for a DHCP lease.
    pub fn new(link: L, policy: Policy) -> Self {
        let mut device = LinkDevice::new(link);
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(device.link.mac())));
        config.random_seed = random_u64();
        let epoch = std::time::Instant::now();
        let iface = Interface::new(config, &mut device, Instant::from_millis(0));
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        let queries: Vec<Option<dns::DnsQuery>> = (0..MAX_QUERIES).map(|_| None).collect();
        let dns = sockets.add(dns::Socket::new(&[], queries));
        let port_seed = (random_u64() % 8192) as u16;
        Self {
            device,
            iface,
            sockets,
            dhcp,
            dns,
            tcp: Vec::new(),
            lease: None,
            policy,
            blocked: 0,
            next_port: FIRST_PORT + port_seed,
            epoch,
            log: Vec::new(),
            announced: None,
        }
    }

    fn now(&self) -> Instant {
        Instant::from_millis(self.epoch.elapsed().as_millis() as i64)
    }

    /// What happened worth a log line since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The link (tests inspect the simulated wire).
    pub fn link(&mut self) -> &mut L {
        &mut self.device.link
    }

    /// The link, to look at.
    pub fn link_ref(&self) -> &L {
        &self.device.link
    }

    /// The lease, if any.
    pub fn lease(&self) -> Option<&Lease> {
        self.lease.as_ref()
    }

    /// Run the stack: take received frames, run timers, send what is due,
    /// follow the DHCP lease. Returns whether any socket changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        // Until quiet: a reply on a simulated wire arrives during the poll.
        for _ in 0..64 {
            let now = self.now();
            let r = self.iface.poll(now, &mut self.device, &mut self.sockets);
            let dhcp = self.poll_dhcp();
            let more = !matches!(r, smoltcp::iface::PollResult::None) || dhcp;
            changed |= more;
            if !more && !self.device.has_rx() {
                break;
            }
        }
        self.device.link.flush();
        self.announce();
        changed
    }

    /// Tell the link the leased address and, once ARP has shown it, the
    /// gateway's MAC (Aetherion's `SET_IPV4`).
    fn announce(&mut self) {
        let Some(lease) = &self.lease else { return };
        let want = (lease.address.address(), lease.gateway.and_then(|g| self.device.arp_mac(g)));
        if self.announced == Some(want) {
            return;
        }
        self.announced = Some(want);
        let mac = want.1.map_or("not known yet".into(), |m| sovereign_sdk::net::mac_string(&m));
        match self.device.link.configured(want.0, want.1) {
            Ok(()) => self.log.push(format!("link configured: address {}, gateway MAC {mac}", want.0)),
            Err(e) => self.log.push(format!("link configuration ({}) refused: {e}", want.0)),
        }
    }

    /// How long until the stack needs a poll anyway.
    pub fn poll_delay(&mut self) -> Option<Duration> {
        let now = self.now();
        self.iface.poll_delay(now, &self.sockets).map(|d| Duration::from_millis(d.total_millis()))
    }

    fn poll_dhcp(&mut self) -> bool {
        let event = match self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
            None => return false,
            Some(dhcpv4::Event::Deconfigured) => None,
            Some(dhcpv4::Event::Configured(c)) => {
                Some(Lease { address: c.address, gateway: c.router, dns: c.dns_servers.iter().copied().collect() })
            }
        };
        match event {
            None => {
                // smoltcp also reports `Deconfigured` once at start.
                if self.lease.is_some() {
                    self.log.push("DHCP lease lost".into());
                }
                self.iface.update_ip_addrs(|a| a.clear());
                self.iface.routes_mut().remove_default_ipv4_route();
                self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(&[]);
                self.lease = None;
            }
            Some(lease) => {
                self.iface.update_ip_addrs(|a| {
                    a.clear();
                    let _ = a.push(IpCidr::Ipv4(lease.address));
                });
                match lease.gateway {
                    Some(gw) => {
                        let _ = self.iface.routes_mut().add_default_ipv4_route(gw);
                    }
                    None => {
                        self.iface.routes_mut().remove_default_ipv4_route();
                    }
                }
                let servers: Vec<IpAddress> = lease.dns.iter().map(|a| IpAddress::Ipv4(*a)).collect();
                self.sockets.get_mut::<dns::Socket>(self.dns).update_servers(&servers);
                let dns: Vec<String> = lease.dns.iter().map(|a| a.to_string()).collect();
                self.log.push(format!(
                    "DHCP lease {} gateway {} dns {}",
                    lease.address,
                    lease.gateway.map_or("none".into(), |g| g.to_string()),
                    if dns.is_empty() { "none".into() } else { dns.join(",") }
                ));
                self.lease = Some(lease);
            }
        }
        true
    }

    /// The link state and configuration.
    pub fn status(&self) -> Status {
        let c = self.device.link.counters();
        let mut s = Status {
            state: LinkState::Configuring,
            blocked: self.blocked,
            link: self.device.link.describe(),
            frames_in: c.frames_in,
            frames_out: c.frames_out,
            kernel_blocked: c.kernel_blocked,
            send_failed: c.send_failed + self.device.dropped,
            ..Status::no_link()
        };
        if let Some(l) = &self.lease {
            s.state = LinkState::Up;
            s.address = Some((l.address.address(), l.address.prefix_len()));
            s.gateway = l.gateway;
            s.dns = l.dns.clone();
        }
        s
    }

    fn up(&self) -> Result<(), Refusal> {
        if self.lease.is_none() {
            return Err((ErrorKind::Offline, "no DHCP lease yet".into()));
        }
        Ok(())
    }

    /// Start looking `name` up (sinkholed names are refused here and never
    /// leave the machine).
    pub fn resolve(&mut self, name: &str) -> Result<Lookup, Refusal> {
        if let Ok(ip) = name.parse::<Ipv4Addr>() {
            return Ok(Lookup::Done(vec![ip]));
        }
        if sovereign_net::proto::is_localhost(name) {
            return Ok(Lookup::Done(vec![Ipv4Addr::LOCALHOST]));
        }
        if !sovereign_net::proto::valid_name(name) {
            return Err((ErrorKind::BadRequest, "not a host name".into()));
        }
        if let Err(why) = self.policy.check_name(name) {
            self.blocked = self.blocked.saturating_add(1);
            self.log.push(format!("refused {name}: {why}"));
            return Err((ErrorKind::Blocked, why));
        }
        self.up()?;
        if self.lease.as_ref().is_some_and(|l| l.dns.is_empty()) {
            return Err((ErrorKind::Offline, "the lease named no DNS server".into()));
        }
        let cx = self.iface.context();
        match self.sockets.get_mut::<dns::Socket>(self.dns).start_query(cx, name, DnsQueryType::A) {
            Ok(q) => Ok(Lookup::Pending(q)),
            Err(dns::StartQueryError::NoFreeSlot) => Err((ErrorKind::Busy, "too many lookups".into())),
            Err(e) => Err((ErrorKind::BadRequest, e.to_string())),
        }
    }

    /// The answer to a pending lookup, once there is one.
    pub fn lookup_result(&mut self, q: dns::QueryHandle) -> Option<Result<Vec<Ipv4Addr>, Refusal>> {
        match self.sockets.get_mut::<dns::Socket>(self.dns).get_query_result(q) {
            Err(dns::GetQueryResultError::Pending) => None,
            Err(dns::GetQueryResultError::Failed) => Some(Err((ErrorKind::NotFound, "no such name".into()))),
            Ok(addrs) => {
                let v4: Vec<Ipv4Addr> = addrs
                    .iter()
                    .filter_map(|a| match a {
                        IpAddress::Ipv4(a) => Some(*a),
                        #[allow(unreachable_patterns)]
                        _ => None,
                    })
                    .collect();
                Some(if v4.is_empty() { Err((ErrorKind::NotFound, "no IPv4 address".into())) } else { Ok(v4) })
            }
        }
    }

    /// Give up on a lookup.
    pub fn cancel_lookup(&mut self, q: dns::QueryHandle) {
        self.sockets.get_mut::<dns::Socket>(self.dns).cancel_query(q);
    }

    /// Start a TCP connection to `ip`:`port`.
    pub fn connect(&mut self, ip: Ipv4Addr, port: u16) -> Result<SocketHandle, Refusal> {
        if port == 0 {
            return Err((ErrorKind::BadRequest, "port 0".into()));
        }
        // TODO(PUI-27): a loopback connection goes to the kernel's AF_INET.
        if ip.is_loopback() {
            return Err((ErrorKind::Refused, sovereign_net::proto::LOOPBACK_REFUSED.into()));
        }
        if let Err(why) = self.policy.check_endpoint(ip, port) {
            self.log.push(format!("refused {ip}:{port}: {why}"));
            return Err((ErrorKind::Blocked, why));
        }
        self.up()?;
        if self.tcp.len() >= MAX_TCP {
            return Err((ErrorKind::Busy, "too many connections".into()));
        }
        let mut sock =
            tcp::Socket::new(tcp::SocketBuffer::new(vec![0; TCP_BUFFER]), tcp::SocketBuffer::new(vec![0; TCP_BUFFER]));
        sock.set_keep_alive(Some(smoltcp::time::Duration::from_secs(60)));
        let local = self.next_port;
        self.next_port = if local == u16::MAX { FIRST_PORT } else { local + 1 };
        let cx = self.iface.context();
        sock.connect(cx, (IpAddress::Ipv4(ip), port), local)
            .map_err(|e| (ErrorKind::BadRequest, format!("connect: {e}")))?;
        let h = self.sockets.add(sock);
        self.tcp.push(h);
        Ok(h)
    }

    /// A TCP connection's socket.
    pub fn tcp(&mut self, h: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(h)
    }

    /// Forget a TCP connection (reset it if it is still open).
    pub fn release(&mut self, h: SocketHandle) {
        if let Some(i) = self.tcp.iter().position(|x| *x == h) {
            self.tcp.swap_remove(i);
            let s = self.sockets.get_mut::<tcp::Socket>(h);
            if s.is_open() {
                s.abort();
            }
            // Let the RST go out before the socket disappears.
            let now = self.now();
            self.iface.poll(now, &mut self.device, &mut self.sockets);
            self.sockets.remove(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use smoltcp::wire::{DnsFlags, DnsOpcode, DnsPacket, DnsQueryType, DnsQuestion, DnsRepr};

    use super::{DNS_UDP_PAYLOAD_MAX, dns_udp_payload};

    /// The query smoltcp's DNS socket sends (its `dispatch`: the same
    /// `Repr`, flags and opcode), for `name`.
    fn smoltcp_query(name: &[u8]) -> Vec<u8> {
        let repr = DnsRepr {
            transaction_id: 0x1234,
            flags: DnsFlags::RECURSION_DESIRED,
            opcode: DnsOpcode::Query,
            question: DnsQuestion { name, type_: DnsQueryType::A },
        };
        let mut b = vec![0u8; repr.buffer_len()];
        repr.emit(&mut DnsPacket::new_unchecked(&mut b[..]));
        b
    }

    /// `query` with an EDNS0 OPT record advertising `size` appended.
    fn with_opt(mut query: Vec<u8>, size: u16) -> Vec<u8> {
        query[11] += 1; // ARCOUNT
        query.extend_from_slice(&[0, 0, 41]);
        query.extend_from_slice(&size.to_be_bytes());
        query.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        query
    }

    #[test]
    fn queries_never_advertise_more_than_one_unfragmented_frame() {
        let q = smoltcp_query(b"\x04test\x09sovereign\x08internal\x00");
        // What goes on the wire today: no OPT record, the classic 512.
        assert_eq!(dns_udp_payload(&q), Some(512));
        assert!(dns_udp_payload(&q).is_some_and(|n| n <= DNS_UDP_PAYLOAD_MAX));
        // The check sees an EDNS0 buffer size, and refuses the common 4096.
        assert_eq!(dns_udp_payload(&with_opt(q.clone(), 1232)), Some(1232));
        assert_eq!(dns_udp_payload(&with_opt(q.clone(), 4096)), Some(4096));
        assert_eq!(dns_udp_payload(&with_opt(q.clone(), 100)), Some(512), "RFC 6891: below 512 means 512");
        // Not a query: a response, truncated, two OPT records.
        let mut resp = q.clone();
        resp[2] |= 0x80;
        assert_eq!(dns_udp_payload(&resp), None);
        assert_eq!(dns_udp_payload(&q[..q.len() - 1]), None);
        assert_eq!(dns_udp_payload(&with_opt(with_opt(q, 1232), 1232)), None);
    }
}
