// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The TCP/IP stack: smoltcp over a [`FrameLink`], configured by DHCPv4,
//! resolving through the leased DNS servers ([`resolver`]: EDNS0 at 1232
//! bytes, a fresh port and id per query, retransmission across the
//! servers, TCP when an answer comes back truncated), with the [`Policy`]
//! checked before any query or connection leaves.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::net::Ipv4Addr;
use std::time::Duration;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Cidr};
use sovereign_net::{ErrorKind, LinkState, Load, Status};

use crate::link::{FrameLink, LinkDevice};
use crate::policy::Policy;
use crate::resolver::{self, Reply};
pub use crate::resolver::{UDP_PAYLOAD_MAX as DNS_UDP_PAYLOAD_MAX, udp_payload as dns_udp_payload};

/// Most TCP connections at once. A web page opens dozens (claude.ai about
/// 80, across 8 hosts); a connection asked for while all are open waits
/// for one to close (the server's `Phase::Waiting`).
pub const MAX_TCP: usize = 256;
/// A TCP connection's receive buffer (its window).
const TCP_RX_BUFFER: usize = 64 << 10;
/// A TCP connection's send buffer (the server holds up to 64 KiB more
/// for each client, `server::IN_LIMIT`).
const TCP_TX_BUFFER: usize = 16 << 10;
/// Most DNS queries on the wire at once (each with its own UDP socket);
/// more names wait for a slot.
pub const MAX_QUERIES: usize = 16;
/// Most names waiting for a query slot.
const MAX_WAITING: usize = 1024;
/// Most names the DNS cache keeps.
const DNS_CACHE: usize = 1024;
/// How long a cached answer is used (a short fixed time: the records'
/// TTLs are not read).
pub const DNS_CACHE_TTL: Duration = Duration::from_secs(60);
/// How long a failed lookup is remembered: every session that waited for
/// it sees the failure, and a burst of requests asks only once.
const DNS_FAILED_TTL: Duration = Duration::from_secs(5);
/// A name waiting for a slot this long is dropped (its sessions have
/// timed out: `server::RESOLVE_TIMEOUT` is shorter).
const QUERY_WAIT: Duration = Duration::from_secs(30);
/// First local port for outgoing connections.
const FIRST_PORT: u16 = 49152;
/// UDP sends of one DNS query at most, rotating through the leased servers.
const MAX_SENDS: u32 = 4;
/// The wait after a query's first send (doubled after each send).
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// The most bytes read from a DNS server over TCP (one message and its
/// length).
const DNS_TCP_MAX: usize = 2 + 65535;
/// Most UDP sockets carried for programs at once (`/dev/aetherion-inet`).
pub const MAX_UDP: usize = 64;
/// The largest UDP payload sent: one unfragmented IPv4 packet on a
/// 1500-byte MTU (Aetherion's mesh drops fragments).
pub const MAX_UDP_PAYLOAD: usize = 1500 - 20 - 8;
/// Datagrams a carried UDP socket buffers each way.
const UDP_PACKETS: usize = 16;
/// The detail of a name that exists but has no IPv4 address.
pub const NO_ADDRESS: &str = "no IPv4 address";
/// The detail of a name that does not exist.
pub const NO_SUCH_NAME: &str = "no such name";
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

/// A name lookup answered or in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Answered (a dotted address, `localhost` or the cache).
    Done(Vec<Ipv4Addr>),
    /// Asked (or waiting for a query slot): [`Stack::lookup`] has the
    /// answer once it comes.
    Pending,
}

/// A name being looked up: on the wire (`wire`) or waiting for a slot.
struct Query {
    name: String,
    wire: Option<Asked>,
    since: std::time::Instant,
}

/// A query on the wire ([`resolver`] makes and reads its bytes).
struct Asked {
    id: u16,
    labels: Vec<Vec<u8>>,
    bytes: Vec<u8>,
    servers: Vec<Ipv4Addr>,
    sends: u32,
    next: std::time::Instant,
    via: Via,
}

/// How a query is asked.
enum Via {
    /// Over UDP from its own socket (a fresh port).
    Udp(SocketHandle),
    /// Over TCP after a truncated UDP answer: what is left to send, what
    /// came back.
    Tcp { h: SocketHandle, out: Vec<u8>, buf: Vec<u8> },
    /// Finished: no socket left.
    Done,
}

/// The cache key of a host name.
fn dns_key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// The stack.
pub struct Stack<L: FrameLink> {
    device: LinkDevice<L>,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    tcp: Vec<SocketHandle>,
    /// UDP sockets carried for programs.
    udp: Vec<SocketHandle>,
    lease: Option<Lease>,
    policy: Policy,
    blocked: u32,
    next_port: u16,
    epoch: std::time::Instant,
    log: Vec<String>,
    /// What the link was last told (`configured`).
    announced: Option<(Ipv4Addr, Option<[u8; 6]>)>,
    /// The stack's part of the load (TCP connections, lookups).
    load: Load,
    /// Names being looked up, by [`dns_key`], in the order asked.
    queries: Vec<Query>,
    /// Answers, by [`dns_key`], until they expire.
    cache: HashMap<String, (Vec<Ipv4Addr>, std::time::Instant)>,
    /// Failed lookups, by [`dns_key`], until they expire.
    failed: HashMap<String, (Refusal, std::time::Instant)>,
    /// Most TCP connections at once ([`MAX_TCP`]; tests set fewer).
    max_tcp: usize,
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
        let port_seed = (random_u64() % 8192) as u16;
        Self {
            device,
            iface,
            sockets,
            dhcp,
            tcp: Vec::new(),
            udp: Vec::new(),
            lease: None,
            policy,
            blocked: 0,
            next_port: FIRST_PORT + port_seed,
            epoch,
            log: Vec::new(),
            announced: None,
            load: Load::default(),
            queries: Vec::new(),
            cache: HashMap::new(),
            failed: HashMap::new(),
            max_tcp: MAX_TCP,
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
        let mut changed = self.poll_queries();
        // Until quiet: a reply on a simulated wire arrives during the poll.
        for _ in 0..64 {
            let now = self.now();
            let r = self.iface.poll(now, &mut self.device, &mut self.sockets);
            let dhcp = self.poll_dhcp();
            // A UDP answer that came in this round, a TCP fallback to start.
            let dns = self.poll_queries();
            let more = !matches!(r, smoltcp::iface::PollResult::None) || dhcp || dns;
            changed |= more;
            if !more && !self.device.has_rx() {
                break;
            }
        }
        changed |= self.poll_queries();
        self.device.link.flush();
        self.announce();
        changed
    }

    /// Move the lookups on: read answers (a truncated one is asked again
    /// over TCP), retransmit, collect finished ones into the cache (or the
    /// failures), drop names nobody can still be waiting for, and put
    /// waiting names on the wire while query slots are free. Returns
    /// whether anything changed.
    fn poll_queries(&mut self) -> bool {
        let now = std::time::Instant::now();
        let mut changed = false;
        let mut i = 0;
        while i < self.queries.len() {
            let since = self.queries[i].since;
            let Some(mut asked) = self.queries[i].wire.take() else {
                if now.duration_since(since) > QUERY_WAIT {
                    self.queries.remove(i);
                    changed = true;
                } else {
                    i += 1;
                }
                continue;
            };
            let name = self.queries[i].name.clone();
            let (moved, mut result) = match asked.via {
                Via::Udp(h) => self.step_udp(&name, &mut asked, h, now),
                Via::Tcp { .. } => self.step_tcp(&mut asked),
                Via::Done => (false, None),
            };
            changed |= moved;
            if result.is_none() && now.duration_since(since) > QUERY_WAIT {
                result = Some(Err((ErrorKind::TimedOut, "no DNS answer".into())));
            }
            let Some(answer) = result else {
                self.queries[i].wire = Some(asked);
                i += 1;
                continue;
            };
            self.close_via(&mut asked.via);
            let q = self.queries.remove(i);
            self.load.lookups = self.load.lookups.saturating_sub(1);
            changed = true;
            match answer {
                Ok(addrs) => self.remember(q.name, addrs, now),
                Err(r) => {
                    self.failed.retain(|_, (_, until)| *until > now);
                    self.failed.insert(q.name, (r, now + DNS_FAILED_TTL));
                }
            }
        }
        // Start waiting names, oldest first, while slots are free.
        for i in 0..self.queries.len() {
            if self.load.lookups as usize >= MAX_QUERIES {
                break;
            }
            if self.queries[i].wire.is_some() {
                continue;
            }
            match self.ask(&self.queries[i].name.clone(), now) {
                Ok(asked) => {
                    self.queries[i].wire = Some(asked);
                    self.queries[i].since = now;
                    self.load.lookups += 1;
                    self.load.lookups_peak = self.load.lookups_peak.max(self.load.lookups);
                }
                Err(r) => {
                    let name = std::mem::take(&mut self.queries[i].name);
                    self.failed.insert(name, (r, now + DNS_FAILED_TTL));
                }
            }
            changed = true;
        }
        // Names that could not be asked at all (emptied above).
        self.queries.retain(|q| !q.name.is_empty());
        changed
    }

    /// A new query for `name` (a [`dns_key`]) on its own UDP socket, sent
    /// at the next step.
    fn ask(&mut self, name: &str, now: std::time::Instant) -> Result<Asked, Refusal> {
        let labels = resolver::labels(name).ok_or((ErrorKind::BadRequest, "not a host name".into()))?;
        let servers = self.lease.as_ref().map(|l| l.dns.clone()).unwrap_or_default();
        if servers.is_empty() {
            return Err((ErrorKind::Offline, "no DNS server".into()));
        }
        let rx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4 * 1500]);
        let tx = udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 2], vec![0; 2 * 512]);
        let mut sock = udp::Socket::new(rx, tx);
        sock.bind(self.take_port()).map_err(|e| (ErrorKind::BadRequest, format!("DNS socket: {e}")))?;
        let id = random_u64() as u16;
        let bytes = resolver::query(id, &labels);
        let via = Via::Udp(self.sockets.add(sock));
        Ok(Asked { id, labels, bytes, servers, sends: 0, next: now, via })
    }

    fn take_port(&mut self) -> u16 {
        let port = self.next_port;
        self.next_port = if port == u16::MAX { FIRST_PORT } else { port + 1 };
        port
    }

    /// A query over UDP: read what came back (from one of its servers, to
    /// its id and question), ask the next server after a failure, again
    /// after a wait, or over TCP after a truncated answer. Returns whether
    /// anything happened and the result, once there is one.
    fn step_udp(
        &mut self,
        name: &str,
        q: &mut Asked,
        h: SocketHandle,
        now: std::time::Instant,
    ) -> (bool, Option<Result<Vec<Ipv4Addr>, Refusal>>) {
        let mut changed = false;
        let mut outcome = None;
        let sock = self.sockets.get_mut::<udp::Socket>(h);
        while let Ok((data, meta)) = sock.recv() {
            changed = true;
            let IpAddress::Ipv4(from) = meta.endpoint.addr;
            if meta.endpoint.port != 53 || !q.servers.contains(&from) {
                continue;
            }
            if let Some(reply) = resolver::parse_reply(data, q.id, &q.labels, false) {
                outcome = Some((from, reply));
                break;
            }
        }
        match outcome {
            Some((from, Reply::Truncated)) => {
                self.close_via(&mut q.via);
                let mut tcp = tcp::Socket::new(
                    tcp::SocketBuffer::new(vec![0; DNS_TCP_MAX]),
                    tcp::SocketBuffer::new(vec![0; 1024]),
                );
                let local = self.take_port();
                let cx = self.iface.context();
                if let Err(e) = tcp.connect(cx, (IpAddress::Ipv4(from), 53), local) {
                    return (true, Some(Err((ErrorKind::NotFound, format!("DNS over TCP: {e}")))));
                }
                let h = self.sockets.add(tcp);
                q.via = Via::Tcp { h, out: resolver::tcp_frame(&q.bytes), buf: Vec::new() };
                self.log.push(format!("DNS answer for {name} too large for UDP; asking {from} over TCP"));
                return (true, None);
            }
            // Another server may know: ask it now.
            Some((_, Reply::Failed(_))) if q.sends < MAX_SENDS && q.servers.len() > 1 => q.next = now,
            Some((_, reply)) => return (true, Some(answer(reply))),
            None => {}
        }
        if now < q.next {
            return (changed, None);
        }
        if q.sends >= MAX_SENDS {
            return (true, Some(Err((ErrorKind::TimedOut, "no DNS answer".into()))));
        }
        let server = q.servers[q.sends as usize % q.servers.len()];
        let sock = self.sockets.get_mut::<udp::Socket>(h);
        if sock.send_slice(&q.bytes, (IpAddress::Ipv4(server), 53)).is_ok() {
            q.next = now + RETRY_AFTER * (1 << q.sends);
            q.sends += 1;
        } else {
            q.next = now + Duration::from_millis(100);
        }
        (true, None)
    }

    /// A query over TCP: send the framed query, read until one whole
    /// message is there (or the server closes).
    fn step_tcp(&mut self, q: &mut Asked) -> (bool, Option<Result<Vec<Ipv4Addr>, Refusal>>) {
        let Via::Tcp { h, out, buf } = &mut q.via else { return (false, None) };
        let sock = self.sockets.get_mut::<tcp::Socket>(*h);
        let mut changed = false;
        if !out.is_empty()
            && sock.may_send()
            && let Ok(n) = sock.send_slice(out)
        {
            out.drain(..n);
            changed |= n > 0;
        }
        while sock.can_recv() && buf.len() < DNS_TCP_MAX {
            let room = DNS_TCP_MAX - buf.len();
            let n = sock
                .recv(|b| {
                    let n = b.len().min(room);
                    buf.extend_from_slice(&b[..n]);
                    (n, n)
                })
                .unwrap_or(0);
            if n == 0 {
                break;
            }
            changed = true;
        }
        if let Some(msg) = resolver::tcp_message(buf) {
            let reply = resolver::parse_reply(msg, q.id, &q.labels, true);
            let r = reply.map_or_else(|| Err((ErrorKind::NotFound, "a malformed DNS answer over TCP".into())), answer);
            return (true, Some(r));
        }
        // Closed, or the server sent its FIN and everything before it was read.
        let closed = !sock.is_open()
            || (matches!(
                sock.state(),
                tcp::State::CloseWait | tcp::State::LastAck | tcp::State::Closing | tcp::State::TimeWait
            ) && sock.recv_queue() == 0);
        if closed || buf.len() >= DNS_TCP_MAX {
            return (true, Some(Err((ErrorKind::NotFound, "the DNS server closed the TCP connection".into()))));
        }
        (changed, None)
    }

    /// Drop a query's socket (a TCP one reset first).
    fn close_via(&mut self, via: &mut Via) {
        match std::mem::replace(via, Via::Done) {
            Via::Udp(h) => {
                self.sockets.remove(h);
            }
            Via::Tcp { h, .. } => {
                let s = self.sockets.get_mut::<tcp::Socket>(h);
                if s.is_open() {
                    s.abort();
                }
                // Let the RST go out before the socket disappears.
                let now = self.now();
                self.iface.poll(now, &mut self.device, &mut self.sockets);
                self.sockets.remove(h);
            }
            Via::Done => {}
        }
    }

    /// End every query on the wire with `why` (remembered as a failure).
    fn fail_queries(&mut self, why: &Refusal) {
        let now = std::time::Instant::now();
        let mut i = 0;
        while i < self.queries.len() {
            let Some(mut asked) = self.queries[i].wire.take() else {
                i += 1;
                continue;
            };
            self.close_via(&mut asked.via);
            let q = self.queries.remove(i);
            self.load.lookups = self.load.lookups.saturating_sub(1);
            self.failed.insert(q.name, (why.clone(), now + DNS_FAILED_TTL));
        }
    }

    /// Cache `addrs` for `name` (a [`dns_key`]).
    fn remember(&mut self, name: String, addrs: Vec<Ipv4Addr>, now: std::time::Instant) {
        if self.cache.len() >= DNS_CACHE {
            self.cache.retain(|_, (_, until)| *until > now);
        }
        if self.cache.len() >= DNS_CACHE
            && let Some(oldest) = self.cache.iter().min_by_key(|(_, (_, until))| *until).map(|(k, _)| k.clone())
        {
            self.cache.remove(&oldest);
        }
        self.failed.remove(&name);
        self.cache.insert(name, (addrs, now + DNS_CACHE_TTL));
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
        let iface = self.iface.poll_delay(now, &self.sockets).map(|d| Duration::from_millis(d.total_millis()));
        // The next DNS retransmission.
        let wall = std::time::Instant::now();
        let dns = self
            .queries
            .iter()
            .filter_map(|q| q.wire.as_ref())
            .filter(|a| matches!(a.via, Via::Udp(_)))
            .map(|a| a.next.saturating_duration_since(wall))
            .min();
        match (iface, dns) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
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
                self.fail_queries(&(ErrorKind::Offline, "the DHCP lease was lost".into()));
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
                if self.lease.as_ref().is_none_or(|l| *l != lease) {
                    // Another network or other servers: their answers may differ.
                    self.cache.clear();
                    self.failed.clear();
                }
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
            send_dropped: self.device.dropped,
            send_busy: c.send_busy,
            send_rejected: c.send_rejected,
            recycle_failed: c.recycle_failed,
            load: Load { tcp: self.tcp.len() as u32, send_retries: c.send_retries, ..self.load },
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

    /// Look `name` up (sinkholed names are refused here and never leave
    /// the machine): from the cache, by joining the same name's lookup
    /// already in flight, or by a new query (which waits for a free slot
    /// when all are taken).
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
        let key = dns_key(name);
        if let Some(r) = self.known(&key) {
            if r.is_ok() {
                self.load.dns_cached += 1;
            }
            return r.map(Lookup::Done);
        }
        if self.queries.iter().any(|q| q.name == key) {
            self.load.dns_shared += 1;
            return Ok(Lookup::Pending);
        }
        if self.queries.len() >= MAX_WAITING {
            self.load.busy_lookups += 1;
            if self.load.busy_lookups == 1 {
                self.log.push(format!("busy: refused a lookup of {name} ({MAX_WAITING} names waiting)"));
            }
            return Err((ErrorKind::Busy, "too many lookups".into()));
        }
        self.queries.push(Query { name: key, wire: None, since: std::time::Instant::now() });
        self.poll_queries();
        if self.queries.last().is_some_and(|q| q.wire.is_none()) {
            self.load.waited += 1;
        }
        Ok(Lookup::Pending)
    }

    /// A cached answer or a remembered failure for `key`, if unexpired.
    fn known(&self, key: &str) -> Option<Result<Vec<Ipv4Addr>, Refusal>> {
        let now = std::time::Instant::now();
        if let Some((addrs, until)) = self.cache.get(key)
            && *until > now
        {
            return Some(Ok(addrs.clone()));
        }
        match self.failed.get(key) {
            Some((r, until)) if *until > now => Some(Err(r.clone())),
            _ => None,
        }
    }

    /// The answer for `name` once its lookup ([`Self::resolve`] gave
    /// [`Lookup::Pending`]) has one.
    pub fn lookup(&mut self, name: &str) -> Option<Result<Vec<Ipv4Addr>, Refusal>> {
        let key = dns_key(name);
        if let Some(r) = self.known(&key) {
            return Some(r);
        }
        if self.queries.iter().any(|q| q.name == key) {
            return None;
        }
        // Forgotten (dropped after waiting, or the lease changed): ask again.
        match self.resolve(name) {
            Ok(Lookup::Done(addrs)) => Some(Ok(addrs)),
            Ok(Lookup::Pending) => None,
            Err(r) => Some(Err(r)),
        }
    }

    /// Start a TCP connection to `ip`:`port`.
    pub fn connect(&mut self, ip: Ipv4Addr, port: u16) -> Result<SocketHandle, Refusal> {
        if port == 0 {
            return Err((ErrorKind::BadRequest, "port 0".into()));
        }
        // Loopback is the kernel's (the server relays `localhost` there);
        // the deny list refuses 127.0.0.0/8 here, so no DNS answer leads in.
        if let Err(why) = self.policy.check_endpoint(ip, port) {
            self.log.push(format!("refused {ip}:{port}: {why}"));
            return Err((ErrorKind::Blocked, why));
        }
        self.up()?;
        if !self.tcp_room() {
            self.note_busy_tcp(ip, port);
            return Err((ErrorKind::Busy, "too many connections".into()));
        }
        let mut sock = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_RX_BUFFER]),
            tcp::SocketBuffer::new(vec![0; TCP_TX_BUFFER]),
        );
        sock.set_keep_alive(Some(smoltcp::time::Duration::from_secs(60)));
        let local = self.take_port();
        let cx = self.iface.context();
        sock.connect(cx, (IpAddress::Ipv4(ip), port), local)
            .map_err(|e| (ErrorKind::BadRequest, format!("connect: {e}")))?;
        let h = self.sockets.add(sock);
        self.tcp.push(h);
        self.load.tcp_peak = self.load.tcp_peak.max(self.tcp.len() as u32);
        Ok(h)
    }

    /// Whether another TCP connection fits now.
    pub fn tcp_room(&self) -> bool {
        self.tcp.len() < self.max_tcp
    }

    /// Allow at most `n` TCP connections (at most [`MAX_TCP`]): tests run
    /// out of room without opening hundreds.
    pub fn set_max_tcp(&mut self, n: usize) {
        self.max_tcp = n.clamp(1, MAX_TCP);
    }

    /// A connection request waited for room instead of being refused.
    pub fn note_waited(&mut self) {
        self.load.waited += 1;
    }

    /// A connection request gave up waiting for room.
    pub fn note_busy_tcp(&mut self, ip: Ipv4Addr, port: u16) {
        self.load.busy_tcp += 1;
        if self.load.busy_tcp == 1 {
            let n = self.tcp.len();
            self.log.push(format!("busy: no room for a connection to {ip}:{port} ({n} connections open)"));
        }
    }

    /// A TCP connection's socket.
    pub fn tcp(&mut self, h: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(h)
    }

    /// The leased address, if any.
    pub fn address(&self) -> Option<Ipv4Addr> {
        self.lease.as_ref().map(|l| l.address.address())
    }

    /// The rules the stack enforces.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// A TCP connection's local port (0 before it has one).
    pub fn tcp_local_port(&mut self, h: SocketHandle) -> u16 {
        self.tcp(h).local_endpoint().map_or(0, |e| e.port)
    }

    /// A UDP socket for a program's datagrams, bound to a fresh local
    /// port. At most [`MAX_UDP`] at once.
    pub fn open_udp(&mut self) -> Result<SocketHandle, Refusal> {
        self.up()?;
        if self.udp.len() >= MAX_UDP {
            return Err((ErrorKind::Busy, "too many UDP sockets".into()));
        }
        let rx = udp::PacketBuffer::new(
            vec![udp::PacketMetadata::EMPTY; UDP_PACKETS],
            vec![0; UDP_PACKETS * MAX_UDP_PAYLOAD],
        );
        let tx = udp::PacketBuffer::new(
            vec![udp::PacketMetadata::EMPTY; UDP_PACKETS],
            vec![0; UDP_PACKETS * MAX_UDP_PAYLOAD],
        );
        let mut sock = udp::Socket::new(rx, tx);
        let port = self.take_port();
        sock.bind(port).map_err(|e| (ErrorKind::BadRequest, format!("UDP socket: {e}")))?;
        let h = self.sockets.add(sock);
        self.udp.push(h);
        Ok(h)
    }

    /// A program's UDP socket.
    pub fn udp(&mut self, h: SocketHandle) -> &mut udp::Socket<'static> {
        self.sockets.get_mut::<udp::Socket>(h)
    }

    /// Forget a program's UDP socket.
    pub fn release_udp(&mut self, h: SocketHandle) {
        if let Some(i) = self.udp.iter().position(|x| *x == h) {
            self.udp.swap_remove(i);
            self.sockets.remove(h);
        }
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

/// A DNS answer as the lookup's result.
fn answer(reply: Reply) -> Result<Vec<Ipv4Addr>, Refusal> {
    match reply {
        Reply::Addresses(a) => Ok(a),
        Reply::NoSuchName => Err((ErrorKind::NotFound, NO_SUCH_NAME.into())),
        Reply::NoAddress => Err((ErrorKind::NotFound, NO_ADDRESS.into())),
        Reply::Truncated => Err((ErrorKind::NotFound, "a truncated DNS answer".into())),
        Reply::Failed(rcode) => Err((ErrorKind::NotFound, format!("the DNS server failed (RCODE {rcode})"))),
    }
}
