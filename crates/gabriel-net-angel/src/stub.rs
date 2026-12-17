// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The DNS stub programs ask (`/etc/resolv.conf`: `nameserver 127.0.0.53`):
//! UDP and TCP on the kernel's loopback (Aetherion v4.2.0), answered from
//! the net angel's own resolver, so every lookup passes the telemetry
//! sinkhole and the ad/tracker blocklist, shares the cache and the queries
//! in flight, and reaches the network as the resolver asks (EDNS0 at 1232
//! bytes, TCP when an answer comes back truncated). Programs cannot go
//! around it: the provider refuses their port-53 traffic to anywhere else
//! (`inet`).
//!
//! Questions are answered for class IN. A name is looked up (IPv4 only)
//! whatever the type asked; `A` (and `ANY`) answers carry its addresses,
//! every other type gets an empty `NOERROR`. A sinkholed or blocklisted
//! name is `NXDOMAIN`; a lookup that failed for want of the network is
//! `SERVFAIL`. Answers carry a TTL of [`TTL`] seconds (the resolver keeps
//! no TTL: `stack::DNS_CACHE_TTL`).

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use sovereign_net::ErrorKind;
use sovereign_sdk::poll::Poller;

use crate::stack::{NO_ADDRESS, NO_SUCH_NAME, Refusal};

/// Where programs find the stub.
pub const ADDRESS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(127, 0, 0, 53), 53);
/// The TTL of every answer, in seconds.
pub const TTL: u32 = 60;
/// The UDP answer size without EDNS0.
const UDP_PLAIN: usize = 512;
/// The most a UDP answer is allowed even when a query advertises more
/// (the resolver's own limit).
const UDP_MAX: u16 = 1232;
/// Questions waiting for the resolver at once (beyond: `SERVFAIL`).
const MAX_WAITING: usize = 256;
/// TCP connections at once.
const MAX_CONNS: usize = 16;
/// A TCP connection with nothing to do for this long is closed.
const CONN_IDLE: Duration = Duration::from_secs(10);
/// A question the resolver has not answered in this long is `SERVFAIL`.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// Response codes.
mod rcode {
    pub const NOERROR: u8 = 0;
    pub const FORMERR: u8 = 1;
    pub const SERVFAIL: u8 = 2;
    pub const NXDOMAIN: u8 = 3;
    pub const NOTIMP: u8 = 4;
    pub const REFUSED: u8 = 5;
}
const TYPE_A: u16 = 1;
const TYPE_OPT: u16 = 41;
const TYPE_ANY: u16 = 255;
const CLASS_IN: u16 = 1;

/// A question a program asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The message id.
    pub id: u16,
    /// Recursion desired (echoed).
    pub rd: bool,
    /// The name, lower case, without the final dot.
    pub name: String,
    /// The type asked.
    pub qtype: u16,
    /// The question section as it came (echoed in the answer).
    pub wire: Vec<u8>,
    /// The UDP size an EDNS0 record advertised.
    pub edns: Option<u16>,
}

/// A header-only answer to a message that is a query but not one this stub
/// answers (`rcode`), or `None` for anything that is not a query.
fn header_only(msg: &[u8], code: u8) -> Option<Vec<u8>> {
    if msg.len() < 12 || msg[2] & 0x80 != 0 {
        return None;
    }
    Some(vec![msg[0], msg[1], 0x80 | (msg[2] & 0x79), 0x80 | code, 0, 0, 0, 0, 0, 0, 0, 0])
}

/// Parse a query: the question, or the error answer to send (`None`:
/// drop it, it is not a query).
pub fn parse(msg: &[u8]) -> Result<Question, Option<Vec<u8>>> {
    let formerr = || header_only(msg, rcode::FORMERR);
    if msg.len() < 12 || msg[2] & 0x80 != 0 {
        return Err(None);
    }
    if (msg[2] >> 3) & 0x0f != 0 {
        return Err(header_only(msg, rcode::NOTIMP));
    }
    let count = |o: usize| u16::from_be_bytes([msg[o], msg[o + 1]]);
    if count(4) != 1 || count(6) != 0 || count(8) != 0 || count(10) > 1 {
        return Err(formerr());
    }
    let mut i = 12;
    let mut labels: Vec<String> = Vec::new();
    loop {
        let Some(&n) = msg.get(i) else { return Err(formerr()) };
        i += 1;
        if n == 0 {
            break;
        }
        if n > 63 {
            return Err(formerr());
        }
        let Some(l) = msg.get(i..i + usize::from(n)) else { return Err(formerr()) };
        labels.push(String::from_utf8_lossy(l).to_ascii_lowercase());
        i += usize::from(n);
        if i - 12 > 255 {
            return Err(formerr());
        }
    }
    let Some(t) = msg.get(i..i + 4) else { return Err(formerr()) };
    let (qtype, qclass) = (u16::from_be_bytes([t[0], t[1]]), u16::from_be_bytes([t[2], t[3]]));
    let wire = msg[12..i + 4].to_vec();
    i += 4;
    let mut edns = None;
    if count(10) == 1 {
        // One additional record: only an OPT is understood.
        let Some(r) = msg.get(i..i + 11) else { return Err(formerr()) };
        if r[0] == 0 && u16::from_be_bytes([r[1], r[2]]) == TYPE_OPT {
            edns = Some(u16::from_be_bytes([r[3], r[4]]));
        }
    }
    if qclass != CLASS_IN {
        return Err(header_only(msg, rcode::NOTIMP));
    }
    if labels.is_empty() {
        return Err(header_only(msg, rcode::REFUSED));
    }
    Ok(Question {
        id: u16::from_be_bytes([msg[0], msg[1]]),
        rd: msg[2] & 1 != 0,
        name: labels.join("."),
        qtype,
        wire,
        edns,
    })
}

/// The response code (and addresses) a lookup's outcome comes to.
fn outcome(r: &Result<Vec<Ipv4Addr>, Refusal>) -> (u8, &[Ipv4Addr]) {
    match r {
        Ok(addrs) => (rcode::NOERROR, addrs),
        Err((ErrorKind::Blocked | ErrorKind::BadRequest, _)) => (rcode::NXDOMAIN, &[]),
        Err((ErrorKind::NotFound, why)) if why == NO_SUCH_NAME => (rcode::NXDOMAIN, &[]),
        Err((ErrorKind::NotFound, why)) if why == NO_ADDRESS => (rcode::NOERROR, &[]),
        Err(_) => (rcode::SERVFAIL, &[]),
    }
}

/// The answer to `q` given the lookup's outcome, at most `limit` bytes
/// (addresses left out to fit; never truncated otherwise).
pub fn answer(q: &Question, r: &Result<Vec<Ipv4Addr>, Refusal>, limit: usize) -> Vec<u8> {
    let (code, addrs) = outcome(r);
    let addrs = if matches!(q.qtype, TYPE_A | TYPE_ANY) { addrs } else { &[] };
    let opt = if q.edns.is_some() { 11 } else { 0 };
    let room = limit.saturating_sub(12 + q.wire.len() + opt) / 16;
    let addrs = &addrs[..addrs.len().min(room).min(usize::from(u16::MAX))];
    let mut m = Vec::with_capacity(12 + q.wire.len() + 16 * addrs.len() + opt);
    m.extend_from_slice(&q.id.to_be_bytes());
    m.push(0x80 | u8::from(q.rd));
    m.push(0x80 | code);
    m.extend_from_slice(&[0, 1]);
    m.extend_from_slice(&(addrs.len() as u16).to_be_bytes());
    m.extend_from_slice(&[0, 0, 0, u8::from(q.edns.is_some())]);
    m.extend_from_slice(&q.wire);
    for a in addrs {
        m.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1]);
        m.extend_from_slice(&TTL.to_be_bytes());
        m.extend_from_slice(&[0, 4]);
        m.extend_from_slice(&a.octets());
    }
    if q.edns.is_some() {
        m.extend_from_slice(&[0, 0, 41]);
        m.extend_from_slice(&UDP_MAX.to_be_bytes());
        m.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    }
    m
}

/// The largest UDP answer for `q`.
fn udp_limit(q: &Question) -> usize {
    q.edns.map_or(UDP_PLAIN, |n| usize::from(n.clamp(UDP_PLAIN as u16, UDP_MAX)))
}

/// Where an answer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    Udp(SocketAddr),
    Tcp(u64),
}

#[derive(Debug)]
struct Waiting {
    q: Question,
    to: To,
    since: Instant,
}

#[derive(Debug)]
struct Conn {
    id: u64,
    s: TcpStream,
    inbuf: Vec<u8>,
    out: Vec<u8>,
    active: Instant,
    eof: bool,
    dead: bool,
}

/// Tokens in the server's poller: the UDP socket, the listener, then one
/// per connection from [`CONN_TOKENS`].
pub const UDP_TOKEN: u64 = u64::MAX - 1;
/// The TCP listener's token.
pub const TCP_TOKEN: u64 = u64::MAX - 2;
/// The first connection token.
pub const CONN_TOKENS: u64 = 1 << 61;

/// The stub's sockets and the questions waiting for the resolver.
#[derive(Debug)]
pub struct Stub {
    udp: UdpSocket,
    tcp: TcpListener,
    local: SocketAddr,
    conns: Vec<Conn>,
    next: u64,
    waiting: Vec<Waiting>,
    /// Questions answered, by outcome (for the log).
    pub answered: u64,
}

impl Stub {
    /// Bind UDP and TCP at `at` (port 0: a free UDP port, and TCP on the
    /// same one) and watch both in `poller`.
    pub fn bind(at: SocketAddrV4, poller: &Poller) -> io::Result<Self> {
        let udp = UdpSocket::bind(at)?;
        let local = udp.local_addr()?;
        let tcp = TcpListener::bind(local)?;
        udp.set_nonblocking(true)?;
        tcp.set_nonblocking(true)?;
        poller.add(&udp, UDP_TOKEN)?;
        poller.add(&tcp, TCP_TOKEN)?;
        Ok(Self { udp, tcp, local, conns: Vec::new(), next: 0, waiting: Vec::new(), answered: 0 })
    }

    /// Where it listens.
    pub fn local(&self) -> SocketAddr {
        self.local
    }

    /// Whether questions wait for the resolver.
    pub fn busy(&self) -> bool {
        !self.waiting.is_empty() || self.conns.iter().any(|c| !c.out.is_empty())
    }

    /// Read what came, answer what can be answered: `lookup(name)` is the
    /// resolver (`None`: still asking).
    pub fn step(&mut self, poller: &Poller, mut lookup: impl FnMut(&str) -> Option<Result<Vec<Ipv4Addr>, Refusal>>) {
        self.read_udp();
        self.accept(poller);
        self.read_tcp();
        let now = Instant::now();
        let mut i = 0;
        while i < self.waiting.len() {
            let w = &self.waiting[i];
            let r = match lookup(&w.q.name) {
                Some(r) => r,
                None if now.duration_since(w.since) > ANSWER_WITHIN => {
                    Err((ErrorKind::TimedOut, "no DNS answer".into()))
                }
                None => {
                    i += 1;
                    continue;
                }
            };
            let w = self.waiting.swap_remove(i);
            self.send(w.to, &w.q, &r);
        }
        self.write_tcp(poller);
    }

    fn send(&mut self, to: To, q: &Question, r: &Result<Vec<Ipv4Addr>, Refusal>) {
        self.answered += 1;
        match to {
            To::Udp(peer) => {
                let _ = self.udp.send_to(&answer(q, r, udp_limit(q)), peer);
            }
            To::Tcp(id) => {
                if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                    let m = answer(q, r, usize::from(u16::MAX));
                    c.out.extend_from_slice(&(m.len() as u16).to_be_bytes());
                    c.out.extend_from_slice(&m);
                }
            }
        }
    }

    fn ask(&mut self, msg: &[u8], to: To) {
        match parse(msg) {
            Ok(q) if self.waiting.len() < MAX_WAITING => {
                self.waiting.push(Waiting { q, to, since: Instant::now() });
            }
            Ok(q) => self.send(to, &q, &Err((ErrorKind::Busy, "too many questions".into()))),
            Err(Some(reply)) => match to {
                To::Udp(peer) => {
                    let _ = self.udp.send_to(&reply, peer);
                }
                To::Tcp(id) => {
                    if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                        c.out.extend_from_slice(&(reply.len() as u16).to_be_bytes());
                        c.out.extend_from_slice(&reply);
                    }
                }
            },
            Err(None) => {}
        }
    }

    fn read_udp(&mut self) {
        let mut buf = [0u8; 4096];
        for _ in 0..256 {
            match self.udp.recv_from(&mut buf) {
                Ok((n, peer)) => {
                    let msg = buf[..n].to_vec();
                    self.ask(&msg, To::Udp(peer));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }

    fn accept(&mut self, poller: &Poller) {
        loop {
            match self.tcp.accept() {
                Ok((s, _)) => {
                    if self.conns.len() >= MAX_CONNS || s.set_nonblocking(true).is_err() {
                        continue;
                    }
                    let id = self.next;
                    self.next += 1;
                    if poller.add(&s, CONN_TOKENS + id).is_err() {
                        continue;
                    }
                    let now = Instant::now();
                    self.conns.push(Conn {
                        id,
                        s,
                        inbuf: Vec::new(),
                        out: Vec::new(),
                        active: now,
                        eof: false,
                        dead: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    }

    fn read_tcp(&mut self) {
        let mut asked = Vec::new();
        for c in &mut self.conns {
            let mut buf = [0u8; 4096];
            while !c.eof && !c.dead && c.inbuf.len() < 2 + usize::from(u16::MAX) {
                match c.s.read(&mut buf) {
                    Ok(0) => c.eof = true,
                    Ok(n) => {
                        c.inbuf.extend_from_slice(&buf[..n]);
                        c.active = Instant::now();
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => c.dead = true,
                }
            }
            while let Some(msg) = crate::resolver::tcp_message(&c.inbuf) {
                let used = 2 + msg.len();
                asked.push((c.id, msg.to_vec()));
                c.inbuf.drain(..used);
            }
        }
        for (id, msg) in asked {
            self.ask(&msg, To::Tcp(id));
        }
    }

    fn write_tcp(&mut self, poller: &Poller) {
        let now = Instant::now();
        for c in &mut self.conns {
            while !c.out.is_empty() && !c.dead {
                match c.s.write(&c.out) {
                    Ok(0) => c.dead = true,
                    Ok(n) => {
                        c.out.drain(..n);
                        c.active = now;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => c.dead = true,
                }
            }
            let owed = self.waiting.iter().any(|w| w.to == To::Tcp(c.id));
            if !owed && c.out.is_empty() && (c.eof || now.duration_since(c.active) > CONN_IDLE) {
                c.dead = true;
            }
        }
        for c in self.conns.iter().filter(|c| c.dead) {
            let _ = poller.remove(&c.s);
        }
        self.conns.retain(|c| !c.dead);
        let open: Vec<u64> = self.conns.iter().map(|c| c.id).collect();
        self.waiting.retain(|w| match w.to {
            To::Tcp(id) => open.contains(&id),
            To::Udp(_) => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(id: u16, name: &str, qtype: u16, edns: Option<u16>) -> Vec<u8> {
        let mut m = vec![(id >> 8) as u8, id as u8, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, u8::from(edns.is_some())];
        for l in name.split('.') {
            m.push(l.len() as u8);
            m.extend_from_slice(l.as_bytes());
        }
        m.push(0);
        m.extend_from_slice(&qtype.to_be_bytes());
        m.extend_from_slice(&CLASS_IN.to_be_bytes());
        if let Some(n) = edns {
            m.extend_from_slice(&[0, 0, 41]);
            m.extend_from_slice(&n.to_be_bytes());
            m.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        }
        m
    }

    #[test]
    fn parses_queries() {
        let q = parse(&query(0x1234, "Example.COM", 1, None)).expect("a query");
        assert_eq!((q.id, q.rd, q.name.as_str(), q.qtype, q.edns), (0x1234, true, "example.com", 1, None));
        assert_eq!(q.wire.len(), "Example.COM".len() + 2 + 4);
        let q = parse(&query(1, "a.b", 28, Some(4096))).expect("a query");
        assert_eq!((q.qtype, q.edns), (28, Some(4096)));
        // An answer is dropped; garbage after the header is FORMERR.
        let mut a = query(1, "a.b", 1, None);
        a[2] |= 0x80;
        assert_eq!(parse(&a), Err(None));
        assert_eq!(parse(&[0; 5]), Err(None));
        let mut cut = query(7, "a.b", 1, None);
        cut.truncate(15);
        let e = parse(&cut).expect_err("cut").expect("an answer");
        assert_eq!((e[0], e[1], e[3] & 0x0f), (0, 7, rcode::FORMERR));
        let mut two = query(7, "a.b", 1, None);
        two[5] = 2;
        assert_eq!(parse(&two).expect_err("two questions").expect("answer")[3] & 0x0f, rcode::FORMERR);
        let mut op = query(7, "a.b", 1, None);
        op[2] |= 2 << 3; // STATUS
        assert_eq!(parse(&op).expect_err("opcode").expect("answer")[3] & 0x0f, rcode::NOTIMP);
        let mut chaos = query(7, "a.b", 1, None);
        let n = chaos.len();
        chaos[n - 1] = 3;
        assert_eq!(parse(&chaos).expect_err("class").expect("answer")[3] & 0x0f, rcode::NOTIMP);
        let root = parse(&[0, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1]);
        assert_eq!(root.expect_err("root").expect("answer")[3] & 0x0f, rcode::REFUSED);
    }

    #[test]
    fn answers() {
        let addrs = vec![Ipv4Addr::new(10, 0, 2, 10), Ipv4Addr::new(10, 0, 2, 11)];
        let q = parse(&query(5, "test.sovereign.internal", 1, None)).expect("q");
        let a = answer(&q, &Ok(addrs.clone()), 512);
        assert_eq!(&a[..4], &[0, 5, 0x81, 0x80]);
        assert_eq!(&a[6..8], &[0, 2], "two answers");
        assert_eq!(&a[a.len() - 4..], &[10, 0, 2, 11]);
        // The resolver's own parser reads it back.
        let labels = crate::resolver::labels("test.sovereign.internal").expect("labels");
        assert_eq!(
            crate::resolver::parse_reply(&a, 5, &labels, false),
            Some(crate::resolver::Reply::Addresses(addrs.clone()))
        );
        // AAAA: the name exists, no IPv6 addresses.
        let q6 = parse(&query(6, "test.sovereign.internal", 28, None)).expect("q");
        let a6 = answer(&q6, &Ok(addrs.clone()), 512);
        assert_eq!((a6[3], a6[7]), (0x80, 0));
        // Outcomes.
        let code = |r: Result<Vec<Ipv4Addr>, Refusal>| answer(&q, &r, 512)[3] & 0x0f;
        assert_eq!(code(Err((ErrorKind::Blocked, "ad/tracker blocklist".into()))), rcode::NXDOMAIN);
        assert_eq!(code(Err((ErrorKind::NotFound, NO_SUCH_NAME.into()))), rcode::NXDOMAIN);
        assert_eq!(code(Err((ErrorKind::NotFound, NO_ADDRESS.into()))), rcode::NOERROR);
        assert_eq!(code(Err((ErrorKind::TimedOut, "no DNS answer".into()))), rcode::SERVFAIL);
        assert_eq!(code(Err((ErrorKind::Offline, "no lease".into()))), rcode::SERVFAIL);
        // Many addresses: only what fits in 512 bytes, or the EDNS size.
        let many: Vec<Ipv4Addr> = (1..=100).map(|i| Ipv4Addr::new(10, 0, 3, i)).collect();
        let a = answer(&q, &Ok(many.clone()), 512);
        assert!(a.len() <= 512);
        assert_eq!(u16::from_be_bytes([a[6], a[7]]), ((512 - 12 - q.wire.len()) / 16) as u16);
        let qe = parse(&query(5, "test.sovereign.internal", 1, Some(4096))).expect("q");
        let a = answer(&qe, &Ok(many), udp_limit(&qe));
        assert!(a.len() <= usize::from(UDP_MAX));
        assert_eq!(a[11], 1, "the OPT record");
        assert_eq!(&a[a.len() - 11..a.len() - 6], &[0, 0, 41, 0x04, 0xd0]);
    }

    #[test]
    fn serves_udp_and_tcp_on_loopback() {
        let mut poller = Poller::new().expect("poller");
        let mut stub = Stub::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), &poller).expect("bind");
        let table = |name: &str| -> Option<Result<Vec<Ipv4Addr>, Refusal>> {
            match name {
                "slow.example" => None,
                "test.sovereign.internal" => Some(Ok(vec![Ipv4Addr::new(10, 0, 2, 10)])),
                _ => Some(Err((ErrorKind::NotFound, NO_SUCH_NAME.into()))),
            }
        };
        let client = UdpSocket::bind("127.0.0.1:0").expect("client");
        client.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        client.send_to(&query(9, "test.sovereign.internal", 1, None), stub.local()).expect("send");
        client.send_to(&query(10, "nope.example", 1, None), stub.local()).expect("send");
        client.send_to(&query(11, "slow.example", 1, None), stub.local()).expect("send");
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        let until = Instant::now() + Duration::from_secs(5);
        while got.len() < 2 && Instant::now() < until {
            let _ = poller.wait(Some(Duration::from_millis(50)));
            stub.step(&poller, table);
            client.set_nonblocking(true).expect("nb");
            while let Ok(n) = client.recv(&mut buf) {
                got.push(buf[..n].to_vec());
            }
        }
        got.sort();
        assert_eq!(got.len(), 2, "two answered, one waits");
        assert_eq!((got[0][1], got[0][3] & 0x0f, got[0][7]), (9, 0, 1));
        assert_eq!((got[1][1], got[1][3] & 0x0f), (10, rcode::NXDOMAIN));
        assert!(stub.busy(), "slow.example still waits");

        // TCP: two pipelined questions on one connection.
        let mut s = TcpStream::connect(stub.local()).expect("connect");
        let mut out = Vec::new();
        for m in [query(20, "test.sovereign.internal", 1, None), query(21, "nope.example", 28, None)] {
            out.extend_from_slice(&(m.len() as u16).to_be_bytes());
            out.extend_from_slice(&m);
        }
        s.write_all(&out).expect("write");
        s.set_nonblocking(true).expect("nb");
        let mut inbuf = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        let mut answers = Vec::new();
        while answers.len() < 2 && Instant::now() < until {
            let _ = poller.wait(Some(Duration::from_millis(50)));
            stub.step(&poller, table);
            let mut b = [0u8; 1024];
            if let Ok(n) = s.read(&mut b) {
                inbuf.extend_from_slice(&b[..n]);
            }
            while let Some(m) = crate::resolver::tcp_message(&inbuf) {
                let used = 2 + m.len();
                answers.push(m.to_vec());
                inbuf.drain(..used);
            }
        }
        assert_eq!(answers.len(), 2);
        assert_eq!((answers[0][1], answers[0][7]), (20, 1));
        assert_eq!((answers[1][1], answers[1][3] & 0x0f), (21, rcode::NXDOMAIN));
    }
}
