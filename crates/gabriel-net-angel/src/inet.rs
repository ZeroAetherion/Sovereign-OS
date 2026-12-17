// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! The net angel as Aetherion's `AF_INET` provider (`/dev/aetherion-inet`,
//! v4.2.0): every socket a program opens beyond `127.0.0.0/8` is carried by
//! a smoltcp socket of the net angel's stack, so the deny list governs it
//! as it governs the angel's own clients.
//!
//! * `CONNECT` (TCP): refused with `EACCES` for port 53 (programs ask the
//!   stub on `127.0.0.53`, `stub`, so no lookup goes around the sinkhole)
//!   and for a denied address, `ECONNREFUSED` for a denied port,
//!   `ENETUNREACH` without a lease; else a smoltcp connection, answered
//!   `CONNECTED` once established (`ECONNREFUSED` if the far end resets it,
//!   `ETIMEDOUT` after [`CONNECT_TIMEOUT`]). A connection that finds every
//!   TCP slot taken waits for one within the same limit.
//! * Bytes move both ways between the socket's rings and smoltcp's
//!   buffers, with a `WAKE` whenever an index moved; the remote FIN is an
//!   `EOF` once every byte before it is in the receive ring, a reset is a
//!   `RESET` (`ECONNRESET`). `SHUTDOWN` (write) and `CLOSE` send the FIN
//!   once the transmit ring is drained; a closed socket is `RELEASE`d then
//!   and its connection left to finish (aborted if data arrives for it).
//! * `OPEN` (UDP): a smoltcp UDP socket on a fresh port. Each datagram's
//!   destination is checked (port 53 and denied destinations are dropped
//!   and logged once per socket); datagrams larger than one unfragmented
//!   packet ([`crate::stack::MAX_UDP_PAYLOAD`]) are dropped.
//!
//! TLS stays in the program: the angel carries ciphertext only. The kernel
//! side is behind [`Seat`], so the same code runs against
//! [`sovereign_sdk::inet::Provider`] on Aetherion and against [`Script`]
//! (simulated regions) in tests and the selftest.

use std::collections::BTreeMap;
use std::io;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use smoltcp::wire::IpAddress;
use sovereign_net::ErrorKind;
use sovereign_sdk::inet::{Command, Datagram, Event, EventOp, Region, SimKernel, errno, record_len};

use crate::link::FrameLink;
use crate::stack::{MAX_UDP_PAYLOAD, Stack};

/// A connection's time limit (handshake, or waiting for a TCP slot).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a closed socket's connection may take to finish.
const LINGER: Duration = Duration::from_secs(30);
/// Bytes moved per copy.
const CHUNK: usize = 16 << 10;
/// The DNS port: programs ask the stub instead.
const DNS_PORT: u16 = 53;

/// The kernel's side of the provider.
pub trait Seat {
    /// Every queued event, oldest first.
    fn events(&mut self) -> io::Result<Vec<Event>>;
    /// Send commands (all or none applied).
    fn send(&mut self, cmds: &[Command]) -> io::Result<()>;
    /// Map socket `sock`'s region.
    fn region(&mut self, sock: u32) -> io::Result<Region>;
}

impl Seat for sovereign_sdk::inet::Provider {
    fn events(&mut self) -> io::Result<Vec<Event>> {
        sovereign_sdk::inet::Provider::events(self)
    }

    fn send(&mut self, cmds: &[Command]) -> io::Result<()> {
        sovereign_sdk::inet::Provider::send(self, cmds)
    }

    fn region(&mut self, sock: u32) -> io::Result<Region> {
        sovereign_sdk::inet::Provider::region(self, sock)
    }
}

#[derive(Debug)]
enum Phase {
    /// Every TCP slot is taken.
    Waiting,
    Connecting(SocketHandle),
    Up(SocketHandle),
    /// Reset or ended: nothing more moves.
    Gone,
}

#[derive(Debug)]
struct Tcp {
    dest: (Ipv4Addr, u16),
    phase: Phase,
    since: Instant,
    /// The program shut its writing side.
    shut: bool,
    fin_sent: bool,
    eof_sent: bool,
}

#[derive(Debug)]
enum Kind {
    Tcp(Tcp),
    /// `None`: no UDP socket could be opened (the program was told).
    Udp {
        h: Option<SocketHandle>,
        warned: bool,
    },
}

#[derive(Debug)]
struct Sock {
    region: Region,
    pid: u32,
    kind: Kind,
    /// The program closed its last descriptor.
    closed: bool,
}

/// What the provider has carried (for the log and the selftest).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// TCP connections established.
    pub connected: u64,
    /// TCP connections refused (policy, lease, the far end, time).
    pub refused: u64,
    /// UDP sockets opened.
    pub udp: u64,
    /// Datagrams dropped (policy, port 53, size).
    pub dropped: u64,
    /// Bytes sent and received for programs.
    pub bytes_out: u64,
    /// Bytes received for programs.
    pub bytes_in: u64,
}

/// The provider: the seat, every carried socket.
pub struct Carrier {
    seat: Box<dyn Seat>,
    socks: BTreeMap<u32, Sock>,
    /// Closed connections finishing their FIN exchange.
    lingering: Vec<(SocketHandle, Instant)>,
    out: Vec<Command>,
    log: Vec<String>,
    counts: Counts,
}

impl std::fmt::Debug for Carrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Carrier").field("socks", &self.socks.len()).field("counts", &self.counts).finish()
    }
}

/// Why a destination is refused, as the errno and the words for the log.
fn judge<L: FrameLink>(stack: &Stack<L>, addr: Ipv4Addr, port: u16) -> Result<(), (u32, String)> {
    if port == DNS_PORT {
        return Err((errno::EACCES, "programs ask the DNS stub on 127.0.0.53".into()));
    }
    if stack.policy().denies_port(port) {
        let why = stack.policy().check_endpoint(addr, port).err().unwrap_or_default();
        return Err((errno::ECONNREFUSED, why));
    }
    if let Err(why) = stack.policy().check_endpoint(addr, port) {
        return Err((errno::EACCES, why));
    }
    if stack.address().is_none() {
        return Err((errno::ENETUNREACH, "no DHCP lease yet".into()));
    }
    Ok(())
}

impl Carrier {
    /// The provider on `seat`.
    pub fn new(seat: Box<dyn Seat>) -> Self {
        Self {
            seat,
            socks: BTreeMap::new(),
            lingering: Vec::new(),
            out: Vec::new(),
            log: Vec::new(),
            counts: Counts::default(),
        }
    }

    /// Log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// What has been carried.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Sockets carried now.
    pub fn open(&self) -> usize {
        self.socks.len()
    }

    /// Whether a socket is waiting on something time will change.
    pub fn busy(&self) -> bool {
        !self.lingering.is_empty() || self.socks.values().any(|s| !matches!(s.kind, Kind::Udp { .. }))
    }

    /// Read the kernel's events, move every socket on, send the commands.
    /// Returns whether anything moved (the stack has work).
    pub fn step<L: FrameLink>(&mut self, stack: &mut Stack<L>) -> bool {
        let mut moved = false;
        match self.seat.events() {
            Ok(events) => {
                for e in events {
                    moved = true;
                    self.event(stack, e);
                }
            }
            Err(e) => self.log.push(format!("inet provider: reading events: {e}")),
        }
        let socks: Vec<u32> = self.socks.keys().copied().collect();
        for n in socks {
            moved |= self.pump(stack, n);
        }
        self.linger(stack);
        self.flush();
        moved
    }

    fn event<L: FrameLink>(&mut self, stack: &mut Stack<L>, e: Event) {
        match e.op {
            EventOp::Connect if e.stream => {
                if self.socks.contains_key(&e.sock) {
                    return;
                }
                let refuse = |c: &mut Self, err: u32, why: &str| {
                    c.counts.refused += 1;
                    c.log.push(format!("refused pid {}'s connection to {}:{}: {why}", e.pid, e.addr, e.port));
                    c.out.push(Command::Refused { sock: e.sock, err });
                };
                if let Err((err, why)) = judge(stack, e.addr, e.port) {
                    return refuse(self, err, &why);
                }
                let region = match self.seat.region(e.sock) {
                    Ok(r) => r,
                    Err(why) => return refuse(self, errno::ENOBUFS, &format!("its region: {why}")),
                };
                let tcp = Tcp {
                    dest: (e.addr, e.port),
                    phase: Phase::Waiting,
                    since: Instant::now(),
                    shut: false,
                    fin_sent: false,
                    eof_sent: false,
                };
                self.socks.insert(e.sock, Sock { region, pid: e.pid, kind: Kind::Tcp(tcp), closed: false });
            }
            EventOp::Open if !e.stream => {
                if self.socks.contains_key(&e.sock) {
                    return;
                }
                let region = match self.seat.region(e.sock) {
                    Ok(r) => r,
                    Err(why) => {
                        self.log.push(format!("pid {}'s UDP socket: its region: {why}", e.pid));
                        self.out.push(Command::Reset { sock: e.sock, err: errno::ENOBUFS });
                        return;
                    }
                };
                let h = match stack.open_udp() {
                    Ok(h) => {
                        self.counts.udp += 1;
                        Some(h)
                    }
                    Err((kind, why)) => {
                        let err = if kind == ErrorKind::Offline { errno::ENETUNREACH } else { errno::ENOBUFS };
                        self.log.push(format!("pid {}'s UDP socket refused: {why}", e.pid));
                        self.out.push(Command::Reset { sock: e.sock, err });
                        None
                    }
                };
                self.socks
                    .insert(e.sock, Sock { region, pid: e.pid, kind: Kind::Udp { h, warned: false }, closed: false });
            }
            EventOp::Shutdown => {
                if let Some(Sock { kind: Kind::Tcp(t), .. }) = self.socks.get_mut(&e.sock)
                    && e.how >= 1
                {
                    t.shut = true;
                }
            }
            EventOp::Close => {
                if let Some(s) = self.socks.get_mut(&e.sock) {
                    s.closed = true;
                }
            }
            // The pump looks at every ring each round.
            EventOp::Tx | EventOp::RxRoom | EventOp::Connect | EventOp::Open => {}
        }
    }

    /// Move socket `n` on; whether anything moved.
    fn pump<L: FrameLink>(&mut self, stack: &mut Stack<L>, n: u32) -> bool {
        let Some(mut s) = self.socks.remove(&n) else { return false };
        let (moved, keep) = match s.kind {
            Kind::Tcp(_) => self.pump_tcp(stack, n, &mut s),
            Kind::Udp { .. } => self.pump_udp(stack, n, &mut s),
        };
        if keep {
            self.socks.insert(n, s);
        }
        moved
    }

    fn pump_tcp<L: FrameLink>(&mut self, stack: &mut Stack<L>, n: u32, s: &mut Sock) -> (bool, bool) {
        let Kind::Tcp(t) = &mut s.kind else { return (false, true) };
        let now = Instant::now();
        let (addr, port) = t.dest;
        match t.phase {
            Phase::Waiting => {
                if s.closed {
                    self.out.push(Command::Release(n));
                    return (true, false);
                }
                if stack.tcp_room() {
                    match stack.connect(addr, port) {
                        Ok(h) => {
                            t.phase = Phase::Connecting(h);
                            t.since = now;
                            return (true, true);
                        }
                        Err((ErrorKind::Busy, _)) => {}
                        Err((kind, why)) => {
                            let err = match kind {
                                ErrorKind::Offline => errno::ENETUNREACH,
                                ErrorKind::Blocked => errno::EACCES,
                                _ => errno::ECONNREFUSED,
                            };
                            self.refuse(n, s.pid, t.dest, err, &why);
                            return (true, false);
                        }
                    }
                }
                if now.duration_since(t.since) > CONNECT_TIMEOUT {
                    stack.note_busy_tcp(addr, port);
                    self.refuse(n, s.pid, t.dest, errno::ETIMEDOUT, "no free connection slot");
                    return (true, false);
                }
                (false, true)
            }
            Phase::Connecting(h) => {
                if s.closed {
                    stack.release(h);
                    self.out.push(Command::Release(n));
                    return (true, false);
                }
                match stack.tcp(h).state() {
                    tcp::State::Established => {
                        let local = (stack.address().unwrap_or(Ipv4Addr::UNSPECIFIED), stack.tcp_local_port(h));
                        self.out.push(Command::Connected { sock: n, local });
                        self.counts.connected += 1;
                        t.phase = Phase::Up(h);
                        let (_, keep) = self.stream(stack, n, s, h);
                        (true, keep)
                    }
                    tcp::State::Closed => {
                        stack.release(h);
                        self.refuse(n, s.pid, t.dest, errno::ECONNREFUSED, &sovereign_net::proto::refused(addr, port));
                        (true, false)
                    }
                    _ if now.duration_since(t.since) > CONNECT_TIMEOUT => {
                        stack.release(h);
                        self.refuse(n, s.pid, t.dest, errno::ETIMEDOUT, "no answer");
                        (true, false)
                    }
                    _ => (false, true),
                }
            }
            Phase::Up(h) => self.stream(stack, n, s, h),
            Phase::Gone => {
                if s.closed {
                    self.out.push(Command::Release(n));
                    return (true, false);
                }
                (false, true)
            }
        }
    }

    fn refuse(&mut self, n: u32, pid: u32, (addr, port): (Ipv4Addr, u16), err: u32, why: &str) {
        self.counts.refused += 1;
        self.log.push(format!("refused pid {pid}'s connection to {addr}:{port}: {why}"));
        self.out.push(Command::Refused { sock: n, err });
    }

    /// An established connection.
    fn stream<L: FrameLink>(&mut self, stack: &mut Stack<L>, n: u32, s: &mut Sock, h: SocketHandle) -> (bool, bool) {
        let pid = s.pid;
        let Kind::Tcp(t) = &mut s.kind else { return (false, true) };
        let mut moved = false;
        let mut woke = false;
        let mut buf = vec![0u8; CHUNK];
        let broken = |c: &mut Self, stack: &mut Stack<L>, t: &mut Tcp, why: io::Error| {
            c.log.push(format!("socket {n} of pid {pid}: {why}"));
            stack.release(h);
            t.phase = Phase::Gone;
            c.out.push(Command::Reset { sock: n, err: errno::ECONNRESET });
        };
        // Program -> network.
        loop {
            let sock = stack.tcp(h);
            if !sock.can_send() {
                break;
            }
            let room = (sock.send_capacity() - sock.send_queue()).min(CHUNK);
            let got = match s.region.tx_peek(&mut buf[..room]) {
                Ok(0) => break,
                Ok(k) => k,
                Err(e) => {
                    broken(self, stack, t, e);
                    return (true, true);
                }
            };
            let sent = stack.tcp(h).send_slice(&buf[..got]).unwrap_or(0);
            if sent == 0 {
                break;
            }
            if let Err(e) = s.region.tx_consume(sent) {
                broken(self, stack, t, e);
                return (true, true);
            }
            self.counts.bytes_out += sent as u64;
            moved = true;
            woke = true;
        }
        let drained = s.region.tx_len().is_ok_and(|k| k == 0);
        if (t.shut || s.closed) && drained && !t.fin_sent {
            stack.tcp(h).close();
            t.fin_sent = true;
            moved = true;
        }
        // Network -> program.
        if !s.closed {
            loop {
                let room = match s.region.rx_room() {
                    Ok(r) => r.min(CHUNK),
                    Err(e) => {
                        broken(self, stack, t, e);
                        return (true, true);
                    }
                };
                let sock = stack.tcp(h);
                if room == 0 || !sock.can_recv() {
                    break;
                }
                let got = sock.recv_slice(&mut buf[..room]).unwrap_or(0);
                if got == 0 {
                    break;
                }
                let put = s.region.rx_push(&buf[..got]).unwrap_or(0);
                debug_assert_eq!(put, got);
                self.counts.bytes_in += got as u64;
                moved = true;
                woke = true;
            }
        }
        let state = stack.tcp(h).state();
        if s.closed {
            // The program is gone: once its bytes are out, release the
            // socket and let the connection finish (Linux resets a
            // connection closed with unread data; so does the angel).
            if drained && t.fin_sent {
                if stack.tcp(h).recv_queue() > 0 {
                    stack.release(h);
                } else {
                    self.lingering.push((h, Instant::now()));
                }
                self.out.push(Command::Release(n));
                return (true, false);
            }
            if state == tcp::State::Closed {
                stack.release(h);
                self.out.push(Command::Release(n));
                return (true, false);
            }
        } else if state == tcp::State::Closed && !(t.fin_sent && t.eof_sent) {
            stack.release(h);
            t.phase = Phase::Gone;
            self.out.push(Command::Reset { sock: n, err: errno::ECONNRESET });
            return (true, true);
        } else if !t.eof_sent && !stack.tcp(h).may_recv() && stack.tcp(h).recv_queue() == 0 {
            t.eof_sent = true;
            self.out.push(Command::Eof(n));
            moved = true;
        }
        if woke {
            self.out.push(Command::Wake(n));
        }
        (moved, true)
    }

    fn pump_udp<L: FrameLink>(&mut self, stack: &mut Stack<L>, n: u32, s: &mut Sock) -> (bool, bool) {
        let Kind::Udp { h, warned } = &mut s.kind else { return (false, true) };
        let Some(h) = *h else {
            if s.closed {
                self.out.push(Command::Release(n));
                return (true, false);
            }
            return (false, true);
        };
        if s.closed {
            stack.release_udp(h);
            self.out.push(Command::Release(n));
            return (true, false);
        }
        let mut moved = false;
        // Program -> network: whole datagrams, while smoltcp has room.
        while stack.udp(h).can_send() {
            let d = match s.region.take_datagram() {
                Ok(Some(d)) => d,
                Ok(None) => break,
                Err(e) => {
                    self.log.push(format!("socket {n} of pid {}: {e}", s.pid));
                    stack.release_udp(h);
                    s.kind = Kind::Udp { h: None, warned: true };
                    self.out.push(Command::Reset { sock: n, err: errno::ECONNRESET });
                    return (true, true);
                }
            };
            moved = true;
            let refusal = if d.port == DNS_PORT {
                Some("programs ask the DNS stub on 127.0.0.53".to_string())
            } else if d.payload.len() > MAX_UDP_PAYLOAD {
                Some(format!("{} bytes do not fit one unfragmented packet", d.payload.len()))
            } else {
                stack.policy().check_endpoint(d.addr, d.port).err()
            };
            if let Some(why) = refusal {
                self.counts.dropped += 1;
                if !*warned {
                    *warned = true;
                    self.log.push(format!("dropped pid {}'s datagram to {}:{}: {why}", s.pid, d.addr, d.port));
                }
                continue;
            }
            let to = (IpAddress::Ipv4(d.addr), d.port);
            if stack.udp(h).send_slice(&d.payload, to).is_ok() {
                self.counts.bytes_out += d.payload.len() as u64;
            } else {
                self.counts.dropped += 1;
            }
        }
        // Network -> program: whole datagrams, while the ring has room.
        loop {
            let (len, from) = match stack.udp(h).peek() {
                Ok((p, meta)) => (p.len(), meta.endpoint),
                Err(_) => break,
            };
            match s.region.rx_room() {
                Ok(room) if room >= record_len(len) => {}
                _ => break,
            }
            let Ok((payload, _)) = stack.udp(h).recv() else { break };
            let IpAddress::Ipv4(addr) = from.addr;
            let d = Datagram { addr, port: from.port, payload: payload.to_vec() };
            if s.region.put_datagram(&d).unwrap_or(false) {
                self.counts.bytes_in += len as u64;
                moved = true;
            }
        }
        if moved {
            self.out.push(Command::Wake(n));
        }
        (moved, true)
    }

    /// Release closed connections that have finished (or taken too long).
    fn linger<L: FrameLink>(&mut self, stack: &mut Stack<L>) {
        let now = Instant::now();
        self.lingering.retain(|&(h, since)| {
            let done = !stack.tcp(h).is_open() || now.duration_since(since) > LINGER;
            if done {
                stack.release(h);
            }
            !done
        });
    }

    /// Send the commands: in one write, or (when the kernel refuses the
    /// batch, e.g. a socket that closed meanwhile) one by one.
    fn flush(&mut self) {
        if self.out.is_empty() {
            return;
        }
        let out = std::mem::take(&mut self.out);
        if self.seat.send(&out).is_ok() {
            return;
        }
        for c in &out {
            if let Err(e) = self.seat.send(std::slice::from_ref(c)) {
                self.log.push(format!("inet provider: {c:?} refused by the kernel: {e}"));
            }
        }
    }
}

/// A simulated kernel side: scripted events, simulated regions, every
/// command recorded. For host tests and the selftest.
#[derive(Debug, Default)]
pub struct Script {
    state: std::sync::Arc<std::sync::Mutex<ScriptState>>,
}

#[derive(Debug, Default)]
struct ScriptState {
    events: Vec<Event>,
    regions: BTreeMap<u32, Region>,
    kernels: BTreeMap<u32, SimKernel>,
    commands: Vec<Command>,
}

impl Script {
    /// A new script and a handle to drive it while a [`Carrier`] owns the
    /// other.
    pub fn new() -> (Script, Script) {
        let s = Script::default();
        let h = Script { state: std::sync::Arc::clone(&s.state) };
        (s, h)
    }

    fn with<R>(&self, f: impl FnOnce(&mut ScriptState) -> R) -> R {
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// A program's socket `sock` connects (TCP) or opens (UDP).
    pub fn socket(&self, sock: u32, pid: u32, stream: bool, addr: Ipv4Addr, port: u16) {
        self.with(|s| {
            let (region, kernel) = Region::simulated();
            s.regions.insert(sock, region);
            s.kernels.insert(sock, kernel);
            let op = if stream { EventOp::Connect } else { EventOp::Open };
            s.events.push(Event { op, sock, pid, stream, how: 0, addr, port });
        });
    }

    /// Queue an event for socket `sock`.
    pub fn event(&self, sock: u32, op: EventOp, how: u16) {
        self.with(|s| {
            let stream = !matches!(op, EventOp::Open);
            s.events.push(Event { op, sock, pid: 0, stream, how, addr: Ipv4Addr::UNSPECIFIED, port: 0 });
        });
    }

    /// The program side of socket `sock`'s region.
    pub fn program<R>(&self, sock: u32, f: impl FnOnce(&mut SimKernel) -> R) -> Option<R> {
        self.with(|s| s.kernels.get_mut(&sock).map(f))
    }

    /// The commands sent so far (taken).
    pub fn commands(&self) -> Vec<Command> {
        self.with(|s| std::mem::take(&mut s.commands))
    }
}

impl Seat for Script {
    fn events(&mut self) -> io::Result<Vec<Event>> {
        Ok(self.with(|s| std::mem::take(&mut s.events)))
    }

    fn send(&mut self, cmds: &[Command]) -> io::Result<()> {
        self.with(|s| s.commands.extend_from_slice(cmds));
        Ok(())
    }

    fn region(&mut self, sock: u32) -> io::Result<Region> {
        self.with(|s| s.regions.remove(&sock)).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{ECHO_PORT, SERVER, SimLink, UDP_ECHO_PORT};
    use crate::policy::Policy;

    fn leased() -> Stack<SimLink> {
        let mut stack = Stack::new(SimLink::default(), Policy::default());
        for _ in 0..200 {
            stack.poll();
            if stack.lease().is_some() {
                return stack;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no lease on the mock LAN");
    }

    fn run(
        c: &mut Carrier,
        stack: &mut Stack<SimLink>,
        until: impl Fn(&[Command]) -> bool,
        seen: &mut Vec<Command>,
        h: &Script,
    ) {
        for _ in 0..2000 {
            c.step(stack);
            stack.poll();
            seen.extend(h.commands());
            if until(seen) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("timed out; commands so far: {seen:?}; log: {:?}", c.take_log());
    }

    #[test]
    fn refusals_by_policy() {
        let mut stack = leased();
        let (seat, h) = Script::new();
        let mut c = Carrier::new(Box::new(seat));
        h.socket(1, 40, true, SERVER, 53);
        h.socket(2, 40, true, SERVER, 4317);
        h.socket(3, 40, true, Ipv4Addr::new(224, 0, 0, 1), 80);
        c.step(&mut stack);
        let cmds = h.commands();
        assert!(cmds.contains(&Command::Refused { sock: 1, err: errno::EACCES }), "{cmds:?}");
        assert!(cmds.contains(&Command::Refused { sock: 2, err: errno::ECONNREFUSED }), "{cmds:?}");
        assert!(cmds.contains(&Command::Refused { sock: 3, err: errno::EACCES }), "{cmds:?}");
        assert_eq!(c.open(), 0);
        assert!(c.take_log().iter().any(|l| l.contains("refused pid 40's connection to 10.0.2.10:53")));
        assert_eq!(c.counts().refused, 3);

        // Without a lease: unreachable.
        let mut offline = Stack::new(SimLink::default(), Policy::default());
        h.socket(4, 41, true, SERVER, ECHO_PORT);
        c.step(&mut offline);
        assert_eq!(h.commands(), vec![Command::Refused { sock: 4, err: errno::ENETUNREACH }]);
    }

    #[test]
    fn carries_a_tcp_echo_and_closes() {
        let mut stack = leased();
        let (seat, h) = Script::new();
        let mut c = Carrier::new(Box::new(seat));
        h.socket(7, 50, true, SERVER, ECHO_PORT);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| s.iter().any(|c| matches!(c, Command::Connected { sock: 7, .. })), &mut seen, &h);
        let Some(Command::Connected { local, .. }) = seen.iter().find(|c| matches!(c, Command::Connected { .. }))
        else {
            unreachable!()
        };
        assert_eq!(local.0, crate::mock::CLIENT);
        assert!(local.1 >= 49152);

        // 100 kB through 64 KiB rings: the program sends what fits, reads
        // what came back, and sends the rest.
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
        let mut sent = 0;
        let mut back = Vec::new();
        for _ in 0..5000 {
            sent += h.program(7, |k| k.send(&data[sent..])).expect("socket 7");
            h.event(7, EventOp::Tx, 0);
            c.step(&mut stack);
            stack.poll();
            back.extend(h.program(7, SimKernel::recv).expect("socket 7"));
            if back.len() == data.len() {
                break;
            }
        }
        assert_eq!(back.len(), data.len());
        assert!(back == data, "echoed unchanged");
        assert!(h.commands().contains(&Command::Wake(7)));

        // shutdown(WR): the echo server closes its side: EOF.
        h.event(7, EventOp::Shutdown, 1);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| s.contains(&Command::Eof(7)), &mut seen, &h);
        // close(): released.
        h.event(7, EventOp::Close, 0);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| s.contains(&Command::Release(7)), &mut seen, &h);
        assert_eq!(c.open(), 0);
        let counts = c.counts();
        assert_eq!((counts.connected, counts.bytes_out, counts.bytes_in), (1, 100_000, 100_000));
    }

    #[test]
    fn a_closed_port_is_refused_by_the_far_end() {
        let mut stack = leased();
        let (seat, h) = Script::new();
        let mut c = Carrier::new(Box::new(seat));
        h.socket(2, 51, true, SERVER, 9);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| !s.is_empty(), &mut seen, &h);
        assert_eq!(seen, vec![Command::Refused { sock: 2, err: errno::ECONNREFUSED }]);
        assert!(c.take_log().iter().any(|l| l.contains("10.0.2.10:9 refused the connection")));
    }

    #[test]
    fn a_connection_waits_for_a_slot() {
        let mut stack = leased();
        stack.set_max_tcp(1);
        let (seat, h) = Script::new();
        let mut c = Carrier::new(Box::new(seat));
        h.socket(1, 52, true, SERVER, ECHO_PORT);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| s.iter().any(|c| matches!(c, Command::Connected { sock: 1, .. })), &mut seen, &h);
        h.socket(2, 52, true, SERVER, ECHO_PORT);
        for _ in 0..20 {
            c.step(&mut stack);
            stack.poll();
        }
        assert!(h.commands().iter().all(|c| c.sock() != 2), "socket 2 waits");
        h.event(1, EventOp::Close, 0);
        let mut seen = Vec::new();
        run(&mut c, &mut stack, |s| s.iter().any(|c| matches!(c, Command::Connected { sock: 2, .. })), &mut seen, &h);
        assert!(seen.contains(&Command::Release(1)));
    }

    #[test]
    fn carries_datagrams() {
        let mut stack = leased();
        let (seat, h) = Script::new();
        let mut c = Carrier::new(Box::new(seat));
        h.socket(3, 60, false, Ipv4Addr::UNSPECIFIED, 0);
        c.step(&mut stack);
        let to = |port, payload: &[u8]| Datagram { addr: SERVER, port, payload: payload.to_vec() };
        assert!(h.program(3, |k| k.send_datagram(&to(UDP_ECHO_PORT, b"ping"))).expect("socket 3"));
        assert!(h.program(3, |k| k.send_datagram(&to(53, b"a sneaky query"))).expect("socket 3"));
        assert!(h.program(3, |k| k.send_datagram(&to(UDP_ECHO_PORT, &[1; 2000]))).expect("socket 3"));
        h.event(3, EventOp::Tx, 0);
        let mut got = None;
        for _ in 0..500 {
            c.step(&mut stack);
            stack.poll();
            got = h.program(3, SimKernel::recv_datagram).expect("socket 3");
            if got.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(got, Some(to(UDP_ECHO_PORT, b"ping")), "echoed from the server's port");
        assert_eq!(c.counts().dropped, 2, "port 53 and the oversized one");
        let log = c.take_log();
        assert!(log.iter().any(|l| l.contains("dropped pid 60's datagram to 10.0.2.10:53")), "{log:?}");
        h.event(3, EventOp::Close, 0);
        c.step(&mut stack);
        assert!(h.commands().contains(&Command::Release(3)));
        assert_eq!(c.open(), 0);
    }
}
