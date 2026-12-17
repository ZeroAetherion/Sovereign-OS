// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The net angel's private socket: one session per client connection.
//!
//! A session reads one [`Request`]. `Status` and `Resolve` are answered
//! and the session ends. `Connect` resolves the host (through the
//! sinkhole), checks the deny list, opens a TCP connection and answers
//! `Connected`; from then on the session copies bytes both ways without
//! looking at them, and a close on either side closes the other (FIN for
//! FIN). Lookups time out after [`RESOLVE_TIMEOUT`], connections after
//! [`CONNECT_TIMEOUT`], idle streams after [`IDLE_TIMEOUT`].
//!
//! A page opens dozens of connections at once. Lookups of one name share
//! one query and answers are cached (`Stack::resolve`); a lookup or a
//! connection that finds every slot taken waits for one (within the same
//! time limits) instead of being refused `Busy`.
//!
//! A `Connect` that names loopback itself (`localhost`, or a literal of
//! `127.0.0.0/8`; never a DNS answer) is relayed to the kernel's loopback
//! (Aetherion v4.2.0) for Sovereign Browser and the assistant, the
//! programs that speak only `sovereign-net`; everything else connects to
//! loopback itself. The same loop also runs the `AF_INET` provider
//! ([`crate::inet`]) and the DNS stub ([`crate::stub`]).

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::{Duration, Instant};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use sovereign_net::proto::{ErrorKind, Reply, Request, Status};
use sovereign_sdk::poll::Poller;
use sovereign_sdk::unix::{Listener, Stream};

use crate::inet::{Carrier, Seat};
use crate::link::FrameLink;
use crate::policy::Policy;
use crate::stack::{Lookup, Refusal, Stack};
use crate::stub::Stub;

/// Most client connections at once.
pub const MAX_SESSIONS: usize = 256;
/// A lookup's time limit.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
/// A TCP handshake's time limit.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// An open stream with no bytes either way for this long is closed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
/// Most bytes buffered from a client before the TCP side takes them.
const IN_LIMIT: usize = 64 << 10;
/// Most bytes buffered for a client before it reads them.
const OUT_LIMIT: usize = 256 << 10;

const LISTENER: u64 = 0;
/// The NIC's lane (sessions count up from 1).
const LINK: u64 = u64::MAX;
/// The `/dev/aetherion-inet` seat (the stub's tokens are just below).
const INET: u64 = u64::MAX - 3;
/// Added to a session's token for its relayed loopback connection.
const RELAY: u64 = 1 << 62;
/// A relayed loopback connection's time limit to connect.
const RELAY_CONNECT: Duration = Duration::from_secs(2);
/// The programs whose `localhost` connections are relayed: they speak
/// only `sovereign-net` (every other program connects to loopback itself).
pub const RELAY_CALLERS: &[&str] = &["/bin/sovereign-browser", "/bin/sovereign-ai"];

#[derive(Debug, Clone, Copy)]
enum Then {
    Reply,
    Connect(u16),
}

enum Phase {
    Request,
    Resolving {
        name: String,
        then: Then,
    },
    /// Every TCP connection is taken: waiting for one to close.
    Waiting {
        addr: Ipv4Addr,
        port: u16,
    },
    Connecting {
        h: SocketHandle,
        addr: Ipv4Addr,
        port: u16,
    },
    Streaming {
        h: SocketHandle,
        fin_sent: bool,
        shut: bool,
    },
    /// A loopback connection relayed to the kernel's `AF_INET`.
    Relay {
        tcp: TcpStream,
        fin_sent: bool,
        shut: bool,
        remote_eof: bool,
    },
    Closing,
}

impl std::fmt::Debug for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Request => "Request",
            Self::Resolving { .. } => "Resolving",
            Self::Waiting { .. } => "Waiting",
            Self::Connecting { .. } => "Connecting",
            Self::Streaming { .. } => "Streaming",
            Self::Relay { .. } => "Relay",
            Self::Closing => "Closing",
        })
    }
}

#[derive(Debug)]
struct Session {
    token: u64,
    sock: Stream,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    phase: Phase,
    since: Instant,
    active: Instant,
    client_eof: bool,
    dead: bool,
}

impl Session {
    fn reply(&mut self, r: &Reply) {
        self.outbuf.extend_from_slice(&r.encode());
    }

    fn fail(&mut self, (kind, message): Refusal) {
        self.reply(&Reply::Error { kind, message });
        self.phase = Phase::Closing;
    }
}

/// The socket server and the stack it serves (none: offline).
pub struct Server<L: FrameLink> {
    listener: Listener,
    poller: Poller,
    stack: Option<Stack<L>>,
    sessions: Vec<Session>,
    next_token: u64,
    log: Vec<String>,
    offline_reason: String,
    /// The most sessions at once.
    sessions_peak: u32,
    /// Clients refused for want of room.
    busy_sessions: u32,
    /// The `AF_INET` provider, once registered.
    inet: Option<Carrier>,
    /// The DNS stub, once bound.
    stub: Option<Stub>,
}

impl<L: FrameLink> std::fmt::Debug for Server<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("sessions", &self.sessions.len()).field("stack", &self.stack).finish()
    }
}

fn offline(why: &str) -> Refusal {
    (ErrorKind::Offline, format!("no network link ({why})"))
}

impl<L: FrameLink> Server<L> {
    /// Listen at the abstract socket `name`, serving `stack` (or answering
    /// `Offline` without one).
    pub fn bind(name: &str, stack: Option<Stack<L>>) -> io::Result<Self> {
        let listener = Listener::bind(name)?;
        let poller = Poller::new()?;
        poller.add(&listener, LISTENER)?;
        Ok(Self {
            listener,
            poller,
            stack,
            sessions: Vec::new(),
            next_token: 1,
            log: Vec::new(),
            offline_reason: "none configured".into(),
            sessions_peak: 0,
            busy_sessions: 0,
            inet: None,
            stub: None,
        })
    }

    /// Carry programs' `AF_INET` sockets: `provider` is the registered seat
    /// (`/dev/aetherion-inet`), watched in the loop. Needs a stack.
    pub fn serve_inet(&mut self, provider: sovereign_sdk::inet::Provider) -> io::Result<()> {
        self.poller.add(&provider, INET)?;
        self.inet = Some(Carrier::new(Box::new(provider)));
        Ok(())
    }

    /// Carry sockets for a simulated kernel side (tests, the selftest).
    pub fn carry_for(&mut self, seat: Box<dyn Seat>) {
        self.inet = Some(Carrier::new(seat));
    }

    /// The provider, if registered.
    pub fn carrier(&self) -> Option<&Carrier> {
        self.inet.as_ref()
    }

    /// Answer DNS questions at `at` (UDP and TCP); where it listens.
    pub fn serve_dns(&mut self, at: SocketAddrV4) -> io::Result<SocketAddr> {
        let stub = Stub::bind(at, &self.poller)?;
        let local = stub.local();
        self.stub = Some(stub);
        Ok(local)
    }

    /// Questions the stub has answered.
    pub fn dns_answered(&self) -> u64 {
        self.stub.as_ref().map_or(0, |s| s.answered)
    }

    /// Why there is no stack (said in every `Offline` answer).
    pub fn set_offline_reason(&mut self, why: &str) {
        self.offline_reason = why.into();
    }

    /// The stack.
    pub fn stack(&mut self) -> Option<&mut Stack<L>> {
        self.stack.as_mut()
    }

    /// Give the stack back (tests inspect its simulated wire).
    pub fn into_stack(self) -> Option<Stack<L>> {
        self.stack
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        let mut out = std::mem::take(&mut self.log);
        if let Some(s) = self.stack.as_mut() {
            out.extend(s.take_log());
        }
        if let Some(c) = self.inet.as_mut() {
            out.extend(c.take_log());
        }
        out
    }

    fn status(&self) -> Status {
        let mut st = match &self.stack {
            Some(s) => s.status(),
            None => Status::no_link(),
        };
        st.load.sessions = self.sessions.len() as u32;
        st.load.sessions_peak = self.sessions_peak;
        st.load.busy_sessions = self.busy_sessions;
        st
    }

    /// Wait for work (at most `max_wait`), then do it.
    pub fn run_once(&mut self, max_wait: Duration) -> io::Result<()> {
        let busy = self.sessions.iter().any(|s| !matches!(s.phase, Phase::Request) || !s.outbuf.is_empty())
            || self.inet.as_ref().is_some_and(Carrier::busy)
            || self.stub.as_ref().is_some_and(Stub::busy);
        let mut wait = if busy { Duration::from_millis(5) } else { max_wait };
        if let Some(d) = self.stack.as_mut().and_then(|s| s.poll_delay()) {
            wait = wait.min(d);
        }
        let ready = self.poller.wait(Some(wait))?;
        if ready.contains(&LISTENER) {
            self.accept()?;
        }
        for s in &mut self.sessions {
            read_client(s);
        }
        self.pump();
        self.carry();
        if let Some(stack) = self.stack.as_mut() {
            stack.poll();
        }
        self.pump();
        self.carry();
        self.answer_dns();
        if let Some(stack) = self.stack.as_mut() {
            stack.poll();
        }
        for s in &mut self.sessions {
            write_client(s);
        }
        self.reap();
        Ok(())
    }

    /// Move the provider's sockets on.
    fn carry(&mut self) {
        if let (Some(c), Some(stack)) = (self.inet.as_mut(), self.stack.as_mut())
            && c.step(stack)
        {
            stack.poll();
            c.step(stack);
        }
    }

    /// Answer the stub's questions from the resolver.
    fn answer_dns(&mut self) {
        let Self { stub, stack, poller, offline_reason, .. } = self;
        if let Some(stub) = stub.as_mut() {
            stub.step(poller, |name| lookup(stack.as_mut(), offline_reason, name));
        }
    }

    /// Whether `port` is denied whatever the address.
    fn denies_port(&self, port: u16) -> Option<String> {
        let builtin;
        let policy = match &self.stack {
            Some(s) => s.policy(),
            None => {
                builtin = Policy::builtin();
                &builtin
            }
        };
        if policy.denies_port(port) { policy.check_endpoint(Ipv4Addr::LOCALHOST, port).err() } else { None }
    }

    /// Relay session `s`'s connection to `ip:port` on the kernel's loopback.
    fn relay(&mut self, s: &mut Session, ip: Ipv4Addr, port: u16) {
        let pid = s.sock.peer_pid();
        let exe = pid.and_then(|p| std::fs::read_link(format!("/proc/{p}/exe")).ok());
        let exe = exe.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let trusted = pid == Some(std::process::id()) || RELAY_CALLERS.contains(&exe.as_str());
        if !trusted {
            let who = if exe.is_empty() { "this program".to_string() } else { exe };
            return s.fail((
                ErrorKind::Blocked,
                format!("{who} reaches loopback itself: the net angel relays it only for Sovereign Browser and the assistant"),
            ));
        }
        if let Some(why) = self.denies_port(port) {
            return s.fail((ErrorKind::Blocked, why));
        }
        let tcp = match TcpStream::connect_timeout(&SocketAddr::from((ip, port)), RELAY_CONNECT) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                return s.fail((ErrorKind::Refused, sovereign_net::proto::refused(ip, port)));
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                return s.fail((ErrorKind::TimedOut, format!("{ip}:{port} did not answer")));
            }
            Err(e) => return s.fail((ErrorKind::Refused, format!("{ip}:{port}: {e}"))),
        };
        if tcp.set_nonblocking(true).is_err() || self.poller.add(&tcp, s.token | RELAY).is_err() {
            return s.fail((ErrorKind::Refused, format!("{ip}:{port}: the relay could not be watched")));
        }
        let _ = tcp.set_nodelay(true);
        let who = if pid == Some(std::process::id()) {
            "the net angel".to_string()
        } else {
            std::path::Path::new(&exe).file_name().map_or(exe.clone(), |n| n.to_string_lossy().into_owned())
        };
        self.log.push(format!("relayed {who} (pid {}) to the kernel's loopback {ip}:{port}", pid.unwrap_or(0)));
        s.reply(&Reply::Connected { addr: ip, port });
        s.phase = Phase::Relay { tcp, fin_sent: false, shut: false, remote_eof: false };
        s.active = Instant::now();
        relay_stream(s);
    }

    fn accept(&mut self) -> io::Result<()> {
        while let Some(sock) = self.listener.accept()? {
            if self.sessions.len() >= MAX_SESSIONS {
                self.busy_sessions += 1;
                if self.busy_sessions == 1 {
                    self.log.push(format!("busy: refused a client ({MAX_SESSIONS} clients connected)"));
                }
                let r = Reply::Error { kind: ErrorKind::Busy, message: "too many clients".into() };
                let _ = sock.send(&r.encode(), None);
                continue;
            }
            sock.set_nonblocking(true)?;
            let token = self.next_token;
            self.next_token += 1;
            self.poller.add(&sock, token)?;
            let now = Instant::now();
            self.sessions.push(Session {
                token,
                sock,
                inbuf: Vec::new(),
                outbuf: Vec::new(),
                phase: Phase::Request,
                since: now,
                active: now,
                client_eof: false,
                dead: false,
            });
            self.sessions_peak = self.sessions_peak.max(self.sessions.len() as u32);
        }
        Ok(())
    }

    fn pump(&mut self) {
        let mut sessions = std::mem::take(&mut self.sessions);
        for s in &mut sessions {
            if !s.dead {
                self.step(s);
            }
        }
        self.sessions = sessions;
    }

    fn start_connect(&mut self, s: &mut Session, addr: Ipv4Addr, port: u16) {
        let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
        if !stack.tcp_room() {
            if !matches!(s.phase, Phase::Waiting { .. }) {
                stack.note_waited();
                s.phase = Phase::Waiting { addr, port };
                s.since = Instant::now();
            }
            return;
        }
        match stack.connect(addr, port) {
            Ok(h) => {
                s.phase = Phase::Connecting { h, addr, port };
                s.since = Instant::now();
            }
            Err(r) => s.fail(r),
        }
    }

    fn step(&mut self, s: &mut Session) {
        match s.phase {
            Phase::Request => self.request(s),
            Phase::Resolving { ref name, then } => {
                let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
                match stack.lookup(name) {
                    None if s.since.elapsed() > RESOLVE_TIMEOUT => {
                        s.fail((ErrorKind::TimedOut, "no DNS answer".into()));
                    }
                    None => {}
                    Some(Err(r)) => s.fail(r),
                    Some(Ok(addrs)) => match then {
                        Then::Reply => {
                            s.reply(&Reply::Resolved { addrs });
                            s.phase = Phase::Closing;
                        }
                        Then::Connect(port) => self.start_connect(s, addrs[0], port),
                    },
                }
            }
            Phase::Waiting { addr, port } => {
                let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
                if stack.tcp_room() {
                    self.start_connect(s, addr, port);
                } else if s.since.elapsed() > CONNECT_TIMEOUT {
                    stack.note_busy_tcp(addr, port);
                    s.fail((ErrorKind::Busy, "no room for another connection".into()));
                }
            }
            Phase::Connecting { h, addr, port } => {
                let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
                let state = stack.tcp(h).state();
                if state == tcp::State::Established {
                    s.reply(&Reply::Connected { addr, port });
                    s.phase = Phase::Streaming { h, fin_sent: false, shut: false };
                    s.active = Instant::now();
                    self.stream(s);
                } else if state == tcp::State::Closed {
                    stack.release(h);
                    s.fail((ErrorKind::Refused, format!("{addr}:{port} refused the connection")));
                } else if s.since.elapsed() > CONNECT_TIMEOUT {
                    stack.release(h);
                    s.fail((ErrorKind::TimedOut, format!("{addr}:{port} did not answer")));
                }
            }
            Phase::Streaming { .. } => self.stream(s),
            Phase::Relay { .. } => relay_stream(s),
            Phase::Closing => {
                if s.outbuf.is_empty() {
                    s.dead = true;
                }
            }
        }
    }

    fn request(&mut self, s: &mut Session) {
        let req = match Request::decode(&s.inbuf) {
            Err(e) => return s.fail((ErrorKind::BadRequest, e.to_string())),
            Ok(None) => {
                if s.client_eof {
                    s.dead = true;
                }
                return;
            }
            Ok(Some((req, used))) => {
                s.inbuf.drain(..used);
                req
            }
        };
        match req {
            Request::Status => {
                let st = self.status();
                s.reply(&Reply::Status(st));
                s.phase = Phase::Closing;
            }
            Request::Resolve { name } if self.stack.is_none() => match lookup::<L>(None, &self.offline_reason, &name) {
                Some(Ok(addrs)) => {
                    s.reply(&Reply::Resolved { addrs });
                    s.phase = Phase::Closing;
                }
                _ => s.fail(offline(&self.offline_reason)),
            },
            Request::Connect { port: 0, .. } => s.fail((ErrorKind::BadRequest, "port 0".into())),
            Request::Connect { ref host, port } if sovereign_net::proto::loopback_host(host).is_some() => {
                let ip = sovereign_net::proto::loopback_host(host).unwrap_or(Ipv4Addr::LOCALHOST);
                self.relay(s, ip, port);
            }
            Request::Resolve { name } => {
                let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
                match stack.resolve(&name) {
                    Ok(Lookup::Done(addrs)) => {
                        s.reply(&Reply::Resolved { addrs });
                        s.phase = Phase::Closing;
                    }
                    Ok(Lookup::Pending) => {
                        s.phase = Phase::Resolving { name, then: Then::Reply };
                        s.since = Instant::now();
                    }
                    Err(r) => s.fail(r),
                }
            }
            Request::Connect { host, port } => {
                let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
                if port == 0 {
                    return s.fail((ErrorKind::BadRequest, "port 0".into()));
                }
                match stack.resolve(&host) {
                    Ok(Lookup::Done(addrs)) => self.start_connect(s, addrs[0], port),
                    Ok(Lookup::Pending) => {
                        s.phase = Phase::Resolving { name: host, then: Then::Connect(port) };
                        s.since = Instant::now();
                    }
                    Err(r) => s.fail(r),
                }
            }
        }
    }

    fn stream(&mut self, s: &mut Session) {
        let Phase::Streaming { h, mut fin_sent, mut shut } = s.phase else { return };
        let Some(stack) = self.stack.as_mut() else { return s.fail(offline(&self.offline_reason)) };
        let t = stack.tcp(h);
        let mut moved = false;
        if !s.inbuf.is_empty() && t.can_send() {
            let n = t.send_slice(&s.inbuf).unwrap_or(0);
            s.inbuf.drain(..n);
            moved |= n > 0;
        }
        if s.client_eof && s.inbuf.is_empty() && !fin_sent {
            t.close();
            fin_sent = true;
        }
        while t.can_recv() && s.outbuf.len() < OUT_LIMIT {
            let mut buf = [0u8; 8192];
            let room = (OUT_LIMIT - s.outbuf.len()).min(buf.len());
            match t.recv_slice(&mut buf[..room]) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    s.outbuf.extend_from_slice(&buf[..n]);
                    moved = true;
                }
            }
        }
        let remote_done = !t.may_recv() && t.recv_queue() == 0;
        let closed = !t.is_open();
        if moved {
            s.active = Instant::now();
        }
        if remote_done && s.outbuf.is_empty() && !shut {
            let _ = s.sock.shutdown_write();
            shut = true;
        }
        // Released handles are reused at once: the session must not keep
        // one (`reap` would release another connection's socket).
        if closed && s.outbuf.is_empty() {
            stack.release(h);
            s.phase = Phase::Closing;
            s.dead = true;
            return;
        }
        if s.active.elapsed() > IDLE_TIMEOUT {
            stack.release(h);
            self.log.push("closed an idle connection".into());
            s.phase = Phase::Closing;
            s.dead = true;
            return;
        }
        s.phase = Phase::Streaming { h, fin_sent, shut };
    }

    fn reap(&mut self) {
        let mut i = 0;
        while i < self.sessions.len() {
            if self.sessions[i].dead {
                let s = self.sessions.swap_remove(i);
                let _ = self.poller.remove(&s.sock);
                if let (Phase::Streaming { h, .. } | Phase::Connecting { h, .. }, Some(stack)) =
                    (&s.phase, self.stack.as_mut())
                {
                    stack.release(*h);
                }
                if let Phase::Relay { tcp, .. } = &s.phase {
                    let _ = self.poller.remove(tcp);
                }
                let _ = s.token;
            } else {
                i += 1;
            }
        }
    }
}

/// A name's addresses from the resolver (`None`: still asking); without a
/// stack only addresses, `localhost` and the offline reason.
fn lookup<L: FrameLink>(
    stack: Option<&mut Stack<L>>,
    offline_reason: &str,
    name: &str,
) -> Option<Result<Vec<Ipv4Addr>, Refusal>> {
    match stack {
        Some(stack) => stack.lookup(name),
        None => Some(match name.parse::<Ipv4Addr>() {
            Ok(ip) => Ok(vec![ip]),
            Err(_) if sovereign_net::proto::is_localhost(name) => Ok(vec![Ipv4Addr::LOCALHOST]),
            Err(_) => Err(offline(offline_reason)),
        }),
    }
}

/// Copy a relayed loopback connection's bytes both ways; a close on either
/// side closes the other.
fn relay_stream(s: &mut Session) {
    let Phase::Relay { ref mut tcp, ref mut fin_sent, ref mut shut, ref mut remote_eof } = s.phase else { return };
    let mut moved = false;
    while !s.inbuf.is_empty() {
        match (&*tcp).write(&s.inbuf) {
            Ok(0) => break,
            Ok(n) => {
                s.inbuf.drain(..n);
                moved = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                s.dead = true;
                return;
            }
        }
    }
    if s.client_eof && s.inbuf.is_empty() && !*fin_sent {
        let _ = tcp.shutdown(std::net::Shutdown::Write);
        *fin_sent = true;
    }
    let mut buf = [0u8; 8192];
    while !*remote_eof && s.outbuf.len() < OUT_LIMIT {
        let room = (OUT_LIMIT - s.outbuf.len()).min(buf.len());
        match (&*tcp).read(&mut buf[..room]) {
            Ok(0) => *remote_eof = true,
            Ok(n) => {
                s.outbuf.extend_from_slice(&buf[..n]);
                moved = true;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                s.dead = true;
                return;
            }
        }
    }
    if *remote_eof && s.outbuf.is_empty() && !*shut {
        let _ = s.sock.shutdown_write();
        *shut = true;
    }
    if moved {
        s.active = Instant::now();
    }
    if (*fin_sent && *shut) || s.active.elapsed() > IDLE_TIMEOUT {
        s.dead = true;
    }
}

fn read_client(s: &mut Session) {
    if s.client_eof || s.dead || s.inbuf.len() >= IN_LIMIT {
        return;
    }
    let mut buf = [0u8; 8192];
    loop {
        let room = (IN_LIMIT - s.inbuf.len()).min(buf.len());
        if room == 0 {
            return;
        }
        match (&s.sock).read(&mut buf[..room]) {
            Ok(0) => {
                s.client_eof = true;
                return;
            }
            Ok(n) => s.inbuf.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                s.dead = true;
                return;
            }
        }
    }
}

fn write_client(s: &mut Session) {
    while !s.outbuf.is_empty() && !s.dead {
        match (&s.sock).write(&s.outbuf) {
            Ok(0) => return,
            Ok(n) => {
                s.outbuf.drain(..n);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => s.dead = true,
        }
    }
}

impl Server<crate::aetherion::AetherionLink> {
    /// Also wake up when the NIC's lane has completions.
    pub fn watch_lane(&self) -> io::Result<()> {
        if let Some(s) = &self.stack {
            self.poller.add(s.link_ref().lane(), LINK)?;
        }
        Ok(())
    }
}
