// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Sovereign OS networking for programs.
//!
//! Aetherion has no `AF_INET` sockets: the TCP/IP stack is `gabriel-net-angel`,
//! Gabriel's network Angel (smoltcp, in user space), which owns the network
//! link. Programs reach it over a private `AF_UNIX` socket with this crate:
//!
//! * [`Net::resolve`] looks a name up (through the net angel's DNS sinkhole);
//! * [`Net::connect`] opens a TCP connection and returns it as a
//!   [`TcpStream`] (`Read` + `Write`);
//! * [`tls::TlsConfig::connect`] runs TLS 1.3 over such a stream *in this
//!   process*: the net angel carries only ciphertext and never sees API keys or
//!   plaintext.
//!
//! [`proto`] is the wire format; [`testing`] holds test-only certificates;
//! [`blocklist`] is the ad and tracker list both the net angel (at DNS) and
//! Sovereign Browser (per request) block.

#![forbid(unsafe_code)]

pub mod blocklist;
pub mod proto;
pub mod testing;
pub mod tls;

use std::fmt;
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;

use sovereign_sdk::unix::Stream;

pub use proto::{ErrorKind, LinkState, Load, Status};
use proto::{Reply, Request};

/// A failed network request.
#[derive(Debug)]
pub enum Error {
    /// The net angel refused or failed it.
    Net {
        /// Why.
        kind: ErrorKind,
        /// The net angel's detail.
        message: String,
    },
    /// The net angel is not running, or the socket failed.
    Io(io::Error),
    /// The net angel answered something unexpected.
    Protocol(String),
}

impl Error {
    /// The net angel's reason, if it gave one.
    pub fn kind(&self) -> Option<ErrorKind> {
        match self {
            Self::Net { kind, .. } => Some(*kind),
            _ => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net { kind, message } if message.is_empty() => write!(f, "network: {kind}"),
            Self::Net { kind, message } => write!(f, "network: {kind}: {message}"),
            Self::Io(e) => write!(f, "gabriel-net-angel: {e}"),
            Self::Protocol(m) => write!(f, "gabriel-net-angel protocol: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        let kind = match e.kind() {
            Some(ErrorKind::NotFound) => io::ErrorKind::NotFound,
            Some(ErrorKind::Refused) => io::ErrorKind::ConnectionRefused,
            Some(ErrorKind::TimedOut) => io::ErrorKind::TimedOut,
            Some(ErrorKind::Blocked) => io::ErrorKind::PermissionDenied,
            Some(ErrorKind::BadRequest) => io::ErrorKind::InvalidInput,
            Some(ErrorKind::Offline) => io::ErrorKind::NetworkUnreachable,
            Some(ErrorKind::Busy) => io::ErrorKind::ResourceBusy,
            None => io::ErrorKind::Other,
        };
        io::Error::new(kind, e.to_string())
    }
}

/// The way to the net angel.
#[derive(Debug, Clone)]
pub struct Net {
    socket: String,
}

impl Default for Net {
    fn default() -> Self {
        Self::new()
    }
}

/// A TCP connection through the net angel.
#[derive(Debug)]
pub struct TcpStream {
    sock: Stream,
    /// The remote address and port.
    pub peer: (Ipv4Addr, u16),
}

impl Read for TcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.sock.read(buf)
    }
}

impl Write for TcpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sock.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl TcpStream {
    /// Send no more (TCP FIN); reading goes on.
    pub fn shutdown_write(&self) -> io::Result<()> {
        self.sock.shutdown_write()
    }
}

impl Net {
    /// The net angel at its standard socket.
    pub fn new() -> Self {
        Self { socket: proto::SOCKET.into() }
    }

    /// The net angel at another abstract socket (tests, `--selftest`).
    pub fn at(socket: &str) -> Self {
        Self { socket: socket.into() }
    }

    /// Send `req` on a new connection and read the one reply. Returns the
    /// socket (positioned after the reply) too.
    fn ask(&self, req: &Request) -> Result<(Reply, Stream), Error> {
        let mut sock = Stream::connect(&self.socket).map_err(Error::Io)?;
        sock.write_all(&req.encode()).map_err(Error::Io)?;
        // Read byte by byte up to the end of the reply frame: what follows
        // belongs to the stream (`Connect`).
        let mut buf = Vec::with_capacity(64);
        loop {
            if let Some((reply, used)) = Reply::decode(&buf).map_err(|e| Error::Protocol(e.to_string()))? {
                debug_assert_eq!(used, buf.len());
                return Ok((reply, sock));
            }
            let mut byte = [0u8; 1];
            match sock.read(&mut byte) {
                Ok(0) => return Err(Error::Protocol("the net angel closed the connection before replying".into())),
                Ok(_) => buf.push(byte[0]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }

    fn unexpected(reply: Reply) -> Error {
        match reply {
            Reply::Error { kind, message } => Error::Net { kind, message },
            other => Error::Protocol(format!("unexpected reply {other:?}")),
        }
    }

    /// The net angel's status.
    pub fn status(&self) -> Result<Status, Error> {
        match self.ask(&Request::Status)?.0 {
            Reply::Status(s) => Ok(s),
            other => Err(Self::unexpected(other)),
        }
    }

    /// The IPv4 addresses of `name`.
    pub fn resolve(&self, name: &str) -> Result<Vec<Ipv4Addr>, Error> {
        match self.ask(&Request::Resolve { name: name.into() })?.0 {
            Reply::Resolved { addrs } => Ok(addrs),
            other => Err(Self::unexpected(other)),
        }
    }

    /// A TCP connection to `host` (name or dotted IPv4) on `port`.
    pub fn connect(&self, host: &str, port: u16) -> Result<TcpStream, Error> {
        match self.ask(&Request::Connect { host: host.into(), port })? {
            (Reply::Connected { addr, port }, sock) => Ok(TcpStream { sock, peer: (addr, port) }),
            (other, _) => Err(Self::unexpected(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sovereign_sdk::unix::Listener;

    /// A one-shot fake net angel: answers the first request with `reply`, then
    /// echoes stream bytes.
    fn fake_net_angel(name: &str, reply: Reply) -> std::thread::JoinHandle<Request> {
        let l = Listener::bind(name).expect("bind");
        std::thread::spawn(move || {
            let mut s = loop {
                if let Some(s) = l.accept().expect("accept") {
                    break s;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            };
            s.set_nonblocking(false).expect("blocking");
            let mut buf = Vec::new();
            let req = loop {
                let mut b = [0u8; 64];
                let n = s.read(&mut b).expect("read");
                buf.extend_from_slice(&b[..n]);
                if let Some((req, used)) = Request::decode(&buf).expect("decode") {
                    buf.drain(..used);
                    break req;
                }
            };
            s.write_all(&reply.encode()).expect("reply");
            if matches!(reply, Reply::Connected { .. }) {
                let mut rest = Vec::new();
                s.read_to_end(&mut rest).expect("stream");
                buf.extend_from_slice(&rest);
                s.write_all(&buf).expect("echo");
            }
            req
        })
    }

    #[test]
    fn client_requests() {
        let name = format!("sovereign-net-test-{}-a", std::process::id());
        let t = fake_net_angel(&name, Reply::Resolved { addrs: vec![Ipv4Addr::new(10, 0, 2, 10)] });
        assert_eq!(Net::at(&name).resolve("test.sovereign.internal").expect("resolve"), [Ipv4Addr::new(10, 0, 2, 10)]);
        assert_eq!(t.join().expect("join"), Request::Resolve { name: "test.sovereign.internal".into() });

        let name = format!("sovereign-net-test-{}-b", std::process::id());
        let t = fake_net_angel(&name, Reply::Error { kind: ErrorKind::Blocked, message: "telemetry sinkhole".into() });
        let e = Net::at(&name).resolve("telemetry.example.com").expect_err("blocked");
        assert_eq!(e.kind(), Some(ErrorKind::Blocked));
        assert_eq!(io::Error::from(e).kind(), io::ErrorKind::PermissionDenied);
        t.join().expect("join");

        let name = format!("sovereign-net-test-{}-c", std::process::id());
        let t = fake_net_angel(&name, Reply::Connected { addr: Ipv4Addr::new(10, 0, 2, 10), port: 7 });
        let mut s = Net::at(&name).connect("10.0.2.10", 7).expect("connect");
        assert_eq!(s.peer, (Ipv4Addr::new(10, 0, 2, 10), 7));
        s.write_all(b"echo me").expect("write");
        s.shutdown_write().expect("fin");
        let mut back = Vec::new();
        s.read_to_end(&mut back).expect("read");
        assert_eq!(back, b"echo me");
        assert_eq!(t.join().expect("join"), Request::Connect { host: "10.0.2.10".into(), port: 7 });

        let e = Net::at("sovereign-net-test-nobody-home").status().expect_err("no net angel");
        assert!(matches!(e, Error::Io(_)), "{e}");
    }
}
