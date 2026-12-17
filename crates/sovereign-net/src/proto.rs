// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The `gabriel-net-angel` protocol (no I/O).
//!
//! A program connects to the net angel's abstract socket ([`SOCKET`]) and sends one
//! request. `Resolve` and `Status` are answered and the connection ends.
//! `Connect` is answered with `Connected` (or an `Error`), and from then
//! on the socket *is* the TCP stream: bytes written to it go to the remote
//! host, bytes from the remote host come back, end-of-stream either way is
//! a TCP close. The net angel shuttles bytes and never looks into them: TLS runs in
//! the program ([`crate::tls`]).
//!
//! Frames: `op: u8`, `len: u16` (little-endian, <= [`MAX_PAYLOAD`]), then
//! `len` payload bytes. Strings are UTF-8 with a `u8` length.

use std::fmt;
use std::net::Ipv4Addr;

/// The net angel's abstract socket name.
pub const SOCKET: &str = "sovereign/net-1";
/// Largest payload of one frame.
pub const MAX_PAYLOAD: usize = 1024;
/// Longest host name (DNS limit).
pub const MAX_NAME: usize = 253;
/// Most addresses in one `Resolved`.
pub const MAX_ADDRS: usize = 8;

mod op {
    pub const RESOLVE: u8 = 0x01;
    pub const CONNECT: u8 = 0x02;
    pub const STATUS: u8 = 0x03;
    pub const RESOLVED: u8 = 0x81;
    pub const CONNECTED: u8 = 0x82;
    pub const STATUS_IS: u8 = 0x83;
    pub const ERROR: u8 = 0x8f;
}

/// What a program asks the net angel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The IPv4 addresses of a host name.
    Resolve {
        /// Host name (or a dotted IPv4 address).
        name: String,
    },
    /// Open a TCP connection; the socket becomes the stream.
    Connect {
        /// Host name (resolved by the net angel) or a dotted IPv4 address.
        host: String,
        /// TCP port.
        port: u16,
    },
    /// The link and its configuration.
    Status,
}

/// Why the net angel refused or failed a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// No network link (no NIC, no Net capability, or no raw lane) or
    /// no DHCP lease yet.
    Offline,
    /// The telemetry sinkhole or the deny list refused it.
    Blocked,
    /// The name does not resolve.
    NotFound,
    /// The remote host refused the connection.
    Refused,
    /// No answer in time.
    TimedOut,
    /// Not a valid request (bad name, port 0, ...).
    BadRequest,
    /// The net angel is at its connection limit.
    Busy,
}

impl ErrorKind {
    fn code(self) -> u8 {
        match self {
            Self::Offline => 1,
            Self::Blocked => 2,
            Self::NotFound => 3,
            Self::Refused => 4,
            Self::TimedOut => 5,
            Self::BadRequest => 6,
            Self::Busy => 7,
        }
    }

    fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            1 => Self::Offline,
            2 => Self::Blocked,
            3 => Self::NotFound,
            4 => Self::Refused,
            5 => Self::TimedOut,
            6 => Self::BadRequest,
            7 => Self::Busy,
            _ => return None,
        })
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Offline => "offline",
            Self::Blocked => "blocked",
            Self::NotFound => "not found",
            Self::Refused => "connection refused",
            Self::TimedOut => "timed out",
            Self::BadRequest => "bad request",
            Self::Busy => "busy",
        })
    }
}

/// Where the network stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// No link at all.
    NoLink,
    /// A link, no lease yet.
    Configuring,
    /// Leased and usable.
    Up,
}

/// The net angel's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The link.
    pub state: LinkState,
    /// The leased address and prefix length (`Up` only).
    pub address: Option<(Ipv4Addr, u8)>,
    /// The default gateway.
    pub gateway: Option<Ipv4Addr>,
    /// The DNS servers in use.
    pub dns: Vec<Ipv4Addr>,
    /// How many names the sinkhole refused since start.
    pub blocked: u32,
    /// The NIC, in a line (`virtio-net 52:54:00:12:34:56, link up, mtu
    /// 1500`); empty without one.
    pub link: String,
    /// Frames received and sent through the NIC.
    pub frames_in: u64,
    /// Frames the kernel sent.
    pub frames_out: u64,
    /// Sends the kernel's blackhole dropped or refused (`EPERM`).
    pub kernel_blocked: u64,
    /// Frames the net angel dropped in Ring 3, before the kernel saw them:
    /// no free transmit slot or room in the submission ring, or a frame
    /// the lane refused to submit.
    pub send_dropped: u64,
    /// Sends the kernel kept bouncing as busy (`EAGAIN`: the device queue
    /// stayed full) until the net angel gave up on them.
    pub send_busy: u64,
    /// Sends the kernel rejected (`EINVAL`, `EMSGSIZE`).
    pub send_rejected: u64,
    /// Receive slots the kernel would not take back (no send lost).
    pub recycle_failed: u64,
    /// How busy the net angel is, and what it refused for want of room.
    pub load: Load,
}

/// How busy the net angel is: what it serves now, the most it served at
/// once, and what it turned away or made wait for want of room.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Load {
    /// Client connections served now.
    pub sessions: u32,
    /// The most client connections at once.
    pub sessions_peak: u32,
    /// TCP connections open now.
    pub tcp: u32,
    /// The most TCP connections at once.
    pub tcp_peak: u32,
    /// DNS lookups in flight now.
    pub lookups: u32,
    /// The most DNS lookups in flight at once.
    pub lookups_peak: u32,
    /// Clients refused `Busy`: no room for another connection.
    pub busy_sessions: u32,
    /// Connections refused `Busy`: no room for another TCP connection.
    pub busy_tcp: u32,
    /// Lookups refused `Busy`: no free DNS query slot.
    pub busy_lookups: u32,
    /// Requests that waited for room (a TCP connection or a query slot)
    /// instead of being refused.
    pub waited: u32,
    /// Lookups answered from the DNS cache.
    pub dns_cached: u32,
    /// Lookups answered by the same name's lookup already in flight.
    pub dns_shared: u32,
    /// Sends a full device queue bounced and the net angel submitted again.
    pub send_retries: u64,
}

impl Load {
    /// Requests refused `Busy`, of every kind.
    pub fn busy(&self) -> u64 {
        u64::from(self.busy_sessions) + u64::from(self.busy_tcp) + u64::from(self.busy_lookups)
    }
}

impl Status {
    /// Sends lost, wherever they were lost: in Ring 3 ([`Status::send_dropped`])
    /// or by the kernel ([`Status::send_busy`], [`Status::send_rejected`]).
    pub fn sends_lost(&self) -> u64 {
        self.send_dropped + self.send_busy + self.send_rejected
    }

    /// No link at all.
    pub fn no_link() -> Self {
        Self {
            state: LinkState::NoLink,
            address: None,
            gateway: None,
            dns: vec![],
            blocked: 0,
            link: String::new(),
            frames_in: 0,
            frames_out: 0,
            kernel_blocked: 0,
            send_dropped: 0,
            send_busy: 0,
            send_rejected: 0,
            recycle_failed: 0,
            load: Load::default(),
        }
    }
}

/// What the net angel answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The addresses of a name (at least one).
    Resolved {
        /// IPv4 addresses.
        addrs: Vec<Ipv4Addr>,
    },
    /// The TCP connection is open; the socket is now the stream.
    Connected {
        /// The remote address it reached.
        addr: Ipv4Addr,
        /// The remote port.
        port: u16,
    },
    /// The net angel's status.
    Status(Status),
    /// A refusal or failure.
    Error {
        /// Why.
        kind: ErrorKind,
        /// Detail for people (never secrets: the net angel sees none).
        message: String,
    },
}

/// A frame that does not decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError(pub &'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bad net-angel frame: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    debug_assert!(payload.len() <= MAX_PAYLOAD);
    let mut out = Vec::with_capacity(3 + payload.len());
    out.push(op);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(255)];
    out.push(b.len() as u8);
    out.extend_from_slice(b);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.0.len() < n {
            return Err(DecodeError("short payload"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, DecodeError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }

    fn ip(&mut self) -> Result<Ipv4Addr, DecodeError> {
        let b = self.take(4)?;
        Ok(Ipv4Addr::new(b[0], b[1], b[2], b[3]))
    }

    fn str(&mut self) -> Result<String, DecodeError> {
        let n = self.u8()? as usize;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|_| DecodeError("string is not UTF-8"))
    }

    fn end(&self) -> Result<(), DecodeError> {
        if self.0.is_empty() { Ok(()) } else { Err(DecodeError("trailing bytes")) }
    }
}

/// A frame split off a buffer: op, payload, bytes used.
type Frame<'a> = (u8, &'a [u8], usize);

/// Split one frame off the front of `buf`: `Some((op, payload, used))`, or
/// `None` while it is incomplete.
fn split(buf: &[u8]) -> Result<Option<Frame<'_>>, DecodeError> {
    if buf.len() < 3 {
        return Ok(None);
    }
    let len = u16::from_le_bytes([buf[1], buf[2]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(DecodeError("payload too long"));
    }
    if buf.len() < 3 + len {
        return Ok(None);
    }
    Ok(Some((buf[0], &buf[3..3 + len], 3 + len)))
}

/// Whether `name` is a host name the net angel will look up: 1..=253 bytes of
/// letters, digits, `-` and `.`, labels of 1..=63 bytes.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        })
}

/// Whether `name` is `localhost` or a name under `.localhost`: always
/// `127.0.0.1`, answered without a query (RFC 6761).
pub fn is_localhost(name: &str) -> bool {
    let lower = name.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

/// The loopback address `host` names, if it names one: `localhost` (and
/// names under `.localhost`, RFC 6761) or a literal of `127.0.0.0/8`. A
/// DNS answer never leads into loopback: only these do.
pub fn loopback_host(host: &str) -> Option<Ipv4Addr> {
    if is_localhost(host) {
        return Some(Ipv4Addr::LOCALHOST);
    }
    host.parse::<Ipv4Addr>().ok().filter(Ipv4Addr::is_loopback)
}

/// Why a connection was refused (`ErrorKind::Refused`) when the far end
/// answered it with a reset: the words the net angel and the smoke test's
/// host stand-ins both use.
pub fn refused(addr: Ipv4Addr, port: u16) -> String {
    format!("{addr}:{port} refused the connection")
}

impl Request {
    /// The frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::new();
        match self {
            Self::Resolve { name } => {
                put_str(&mut p, name);
                frame(op::RESOLVE, &p)
            }
            Self::Connect { host, port } => {
                p.extend_from_slice(&port.to_le_bytes());
                put_str(&mut p, host);
                frame(op::CONNECT, &p)
            }
            Self::Status => frame(op::STATUS, &p),
        }
    }

    /// Decode the request at the front of `buf`: `Some((request, used))`
    /// once it is complete.
    pub fn decode(buf: &[u8]) -> Result<Option<(Self, usize)>, DecodeError> {
        let Some((code, payload, used)) = split(buf)? else { return Ok(None) };
        let mut r = Reader(payload);
        let req = match code {
            op::RESOLVE => Self::Resolve { name: r.str()? },
            op::CONNECT => {
                let port = r.u16()?;
                Self::Connect { host: r.str()?, port }
            }
            op::STATUS => Self::Status,
            _ => return Err(DecodeError("unknown request")),
        };
        r.end()?;
        Ok(Some((req, used)))
    }
}

impl Reply {
    /// The frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut p = Vec::new();
        match self {
            Self::Resolved { addrs } => {
                let addrs = &addrs[..addrs.len().min(MAX_ADDRS)];
                p.push(addrs.len() as u8);
                for a in addrs {
                    p.extend_from_slice(&a.octets());
                }
                frame(op::RESOLVED, &p)
            }
            Self::Connected { addr, port } => {
                p.extend_from_slice(&addr.octets());
                p.extend_from_slice(&port.to_le_bytes());
                frame(op::CONNECTED, &p)
            }
            Self::Status(s) => {
                p.push(match s.state {
                    LinkState::NoLink => 0,
                    LinkState::Configuring => 1,
                    LinkState::Up => 2,
                });
                let (ip, prefix) = s.address.unwrap_or((Ipv4Addr::UNSPECIFIED, 0));
                p.extend_from_slice(&ip.octets());
                p.push(prefix);
                p.extend_from_slice(&s.gateway.unwrap_or(Ipv4Addr::UNSPECIFIED).octets());
                let dns = &s.dns[..s.dns.len().min(MAX_ADDRS)];
                p.push(dns.len() as u8);
                for a in dns {
                    p.extend_from_slice(&a.octets());
                }
                p.extend_from_slice(&s.blocked.to_le_bytes());
                let link: String = s.link.chars().take(120).collect();
                put_str(&mut p, &link);
                for c in [
                    s.frames_in,
                    s.frames_out,
                    s.kernel_blocked,
                    s.send_dropped,
                    s.send_busy,
                    s.send_rejected,
                    s.recycle_failed,
                ] {
                    p.extend_from_slice(&c.to_le_bytes());
                }
                let l = &s.load;
                for c in [
                    l.sessions,
                    l.sessions_peak,
                    l.tcp,
                    l.tcp_peak,
                    l.lookups,
                    l.lookups_peak,
                    l.busy_sessions,
                    l.busy_tcp,
                    l.busy_lookups,
                    l.waited,
                    l.dns_cached,
                    l.dns_shared,
                ] {
                    p.extend_from_slice(&c.to_le_bytes());
                }
                p.extend_from_slice(&l.send_retries.to_le_bytes());
                frame(op::STATUS_IS, &p)
            }
            Self::Error { kind, message } => {
                p.push(kind.code());
                put_str(&mut p, message);
                frame(op::ERROR, &p)
            }
        }
    }

    /// Decode the reply at the front of `buf`: `Some((reply, used))` once
    /// it is complete.
    pub fn decode(buf: &[u8]) -> Result<Option<(Self, usize)>, DecodeError> {
        let Some((code, payload, used)) = split(buf)? else { return Ok(None) };
        let mut r = Reader(payload);
        let reply = match code {
            op::RESOLVED => {
                let n = r.u8()? as usize;
                if n == 0 || n > MAX_ADDRS {
                    return Err(DecodeError("address count"));
                }
                Self::Resolved { addrs: (0..n).map(|_| r.ip()).collect::<Result<_, _>>()? }
            }
            op::CONNECTED => Self::Connected { addr: r.ip()?, port: r.u16()? },
            op::STATUS_IS => {
                let state = match r.u8()? {
                    0 => LinkState::NoLink,
                    1 => LinkState::Configuring,
                    2 => LinkState::Up,
                    _ => return Err(DecodeError("link state")),
                };
                let ip = r.ip()?;
                let prefix = r.u8()?;
                let gateway = r.ip()?;
                let n = r.u8()? as usize;
                if n > MAX_ADDRS {
                    return Err(DecodeError("dns count"));
                }
                let dns = (0..n).map(|_| r.ip()).collect::<Result<_, _>>()?;
                let blocked = r.u32()?;
                let link = r.str()?;
                Self::Status(Status {
                    state,
                    address: (state == LinkState::Up).then_some((ip, prefix)),
                    gateway: (!gateway.is_unspecified()).then_some(gateway),
                    dns,
                    blocked,
                    link,
                    frames_in: r.u64()?,
                    frames_out: r.u64()?,
                    kernel_blocked: r.u64()?,
                    send_dropped: r.u64()?,
                    send_busy: r.u64()?,
                    send_rejected: r.u64()?,
                    recycle_failed: r.u64()?,
                    load: Load {
                        sessions: r.u32()?,
                        sessions_peak: r.u32()?,
                        tcp: r.u32()?,
                        tcp_peak: r.u32()?,
                        lookups: r.u32()?,
                        lookups_peak: r.u32()?,
                        busy_sessions: r.u32()?,
                        busy_tcp: r.u32()?,
                        busy_lookups: r.u32()?,
                        waited: r.u32()?,
                        dns_cached: r.u32()?,
                        dns_shared: r.u32()?,
                        send_retries: r.u64()?,
                    },
                })
            }
            op::ERROR => {
                let kind = ErrorKind::from_code(r.u8()?).ok_or(DecodeError("error kind"))?;
                Self::Error { kind, message: r.str()? }
            }
            _ => return Err(DecodeError("unknown reply")),
        };
        r.end()?;
        Ok(Some((reply, used)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_names() {
        for yes in ["localhost", "LOCALHOST", "localhost.", "app.localhost"] {
            assert!(is_localhost(yes), "{yes}");
        }
        for no in ["localhost.evil.example", "notlocalhost", "local", ""] {
            assert!(!is_localhost(no), "{no}");
        }
    }

    #[test]
    fn loopback_hosts() {
        assert_eq!(loopback_host("localhost"), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(loopback_host("app.localhost."), Some(Ipv4Addr::LOCALHOST));
        assert_eq!(loopback_host("127.0.0.53"), Some(Ipv4Addr::new(127, 0, 0, 53)));
        for no in ["10.0.2.100", "128.0.0.1", "localhost.evil.example", "::1", "example.com", ""] {
            assert_eq!(loopback_host(no), None, "{no}");
        }
        assert_eq!(refused(Ipv4Addr::LOCALHOST, 8080), "127.0.0.1:8080 refused the connection");
    }

    #[test]
    fn requests_and_replies_round_trip() {
        for req in [
            Request::Resolve { name: "api.anthropic.com".into() },
            Request::Connect { host: "10.0.2.10".into(), port: 443 },
            Request::Status,
        ] {
            let mut bytes = req.encode();
            bytes.extend_from_slice(b"stream bytes");
            let (back, used) = Request::decode(&bytes).expect("decode").expect("complete");
            assert_eq!(back, req);
            assert_eq!(&bytes[used..], b"stream bytes", "what follows is left alone");
            assert_eq!(Request::decode(&bytes[..used - 1]).expect("partial"), None);
        }
        let status = Status {
            state: LinkState::Up,
            address: Some((Ipv4Addr::new(10, 0, 2, 15), 24)),
            gateway: Some(Ipv4Addr::new(10, 0, 2, 2)),
            dns: vec![Ipv4Addr::new(10, 0, 2, 3)],
            blocked: 7,
            link: "virtio-net 52:54:00:12:34:56, link up, mtu 1500".into(),
            frames_in: 1,
            frames_out: u64::MAX,
            kernel_blocked: 3,
            send_dropped: 4,
            send_busy: 5,
            send_rejected: 6,
            recycle_failed: 7,
            load: Load {
                sessions: 1,
                sessions_peak: 2,
                tcp: 3,
                tcp_peak: 4,
                lookups: 5,
                lookups_peak: 6,
                busy_sessions: 7,
                busy_tcp: 8,
                busy_lookups: 9,
                waited: 10,
                dns_cached: 11,
                dns_shared: 12,
                send_retries: u64::MAX - 1,
            },
        };
        for reply in [
            Reply::Resolved { addrs: vec![Ipv4Addr::new(1, 2, 3, 4), Ipv4Addr::new(5, 6, 7, 8)] },
            Reply::Connected { addr: Ipv4Addr::new(10, 0, 2, 10), port: 443 },
            Reply::Status(status),
            Reply::Status(Status::no_link()),
            Reply::Error { kind: ErrorKind::Blocked, message: "telemetry sinkhole".into() },
        ] {
            let bytes = reply.encode();
            assert_eq!(Reply::decode(&bytes).expect("decode"), Some((reply, bytes.len())));
        }
    }

    #[test]
    fn strict_decoding() {
        assert!(Request::decode(&[0x01, 0xff, 0xff]).is_err(), "longer than MAX_PAYLOAD");
        assert!(Request::decode(&[0x7f, 0, 0]).is_err(), "unknown op");
        assert!(Request::decode(&[op::STATUS, 1, 0, 9]).is_err(), "trailing bytes");
        assert!(Request::decode(&[op::RESOLVE, 2, 0, 1, 0xff]).is_err(), "not UTF-8");
        assert!(Reply::decode(&[op::RESOLVED, 1, 0, 0]).is_err(), "no addresses");
        assert!(Reply::decode(&[op::ERROR, 2, 0, 99, 0]).is_err(), "unknown error kind");
    }

    #[test]
    fn host_names() {
        assert!(valid_name("api.anthropic.com"));
        assert!(valid_name("generativelanguage.googleapis.com"));
        assert!(valid_name("10.0.2.10"));
        for bad in ["", "a..b", "-a.com", "a-.com", "a b.com", "é.com", &"a".repeat(64)] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }
}
