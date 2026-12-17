// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-inet` (Aetherion v4.2.0): the seat of the **network
//! provider**, the one Ring-3 process that carries every `AF_INET` socket
//! beyond loopback, written from `docs/abi/aetherion-inet.md` alone.
//!
//! Aetherion serves `127.0.0.0/8` itself. A program's `connect` or `sendto`
//! to any other address becomes an [`Event`] on the provider's descriptor
//! ([`Provider::events`]); the program's bytes travel through the socket's
//! shared [`Region`] (a transmit ring the kernel fills and a receive ring
//! the provider fills, 64 KiB each), and the provider answers with
//! [`Command`]s ([`Provider::send`]). Opening the device needs EXECUTE on
//! the opener's `InetProvider` capability (kind 12): `EACCES` without it,
//! `EBUSY` while another provider is registered. Closing it unregisters,
//! and every carried connection is cut.
//!
//! [`Region::simulated`] gives a region in private memory with a
//! [`SimKernel`] playing the kernel's side, for host tests of a provider.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::sys::inet as sys;

/// The device.
pub const DEVICE: &str = "/dev/aetherion-inet";
/// Bytes of each ring.
pub const RING: usize = 65536;
/// Bytes of an event or a command.
pub const RECORD: usize = 32;
/// The largest datagram payload.
pub const MAX_DATAGRAM: usize = 65507;
/// Bytes of a datagram record's header.
pub const DATAGRAM_HEADER: usize = 8;

/// Where the transmit ring starts in a region.
const TX_AT: usize = 4096;
/// Where the receive ring starts.
const RX_AT: usize = TX_AT + RING;
/// The index words.
const TX_HEAD: usize = 0;
const TX_TAIL: usize = 1;
const RX_HEAD: usize = 2;
const RX_TAIL: usize = 3;

/// Errno values a provider answers with (x86-64 Linux numbering).
pub mod errno {
    /// Permission denied: a destination the policy refuses.
    pub const EACCES: u32 = 13;
    /// No buffer space: no more sockets.
    pub const ENOBUFS: u32 = 105;
    /// Connection reset by the peer.
    pub const ECONNRESET: u32 = 104;
    /// Network unreachable: no lease.
    pub const ENETUNREACH: u32 = 101;
    /// Connection timed out.
    pub const ETIMEDOUT: u32 = 110;
    /// Connection refused (the peer, or a denied port).
    pub const ECONNREFUSED: u32 = 111;
}

/// What an [`Event`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventOp {
    /// A stream socket connects to `addr:port`: answer with
    /// [`Command::Connected`].
    Connect,
    /// A datagram socket first sends or connects beyond loopback.
    Open,
    /// The transmit ring has new bytes or datagrams.
    Tx,
    /// The program consumed from the receive ring.
    RxRoom,
    /// The program called `shutdown(how)`.
    Shutdown,
    /// The socket's last descriptor closed: drain, end, then
    /// [`Command::Release`].
    Close,
}

/// An event from the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// What happened.
    pub op: EventOp,
    /// The socket's number (1 or more).
    pub sock: u32,
    /// `Connect`, `Open`: the process; else 0.
    pub pid: u32,
    /// A stream (TCP) socket, else a datagram (UDP) one.
    pub stream: bool,
    /// `Shutdown`: 0 read, 1 write, 2 both.
    pub how: u16,
    /// `Connect`: the destination; `Open`: the bound address.
    pub addr: Ipv4Addr,
    /// `Connect`: the destination port; `Open`: the bound port.
    pub port: u16,
}

impl Event {
    /// Decode one 32-byte record.
    pub fn decode(r: &[u8]) -> io::Result<Event> {
        let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("aetherion-inet: {what}"));
        if r.len() != RECORD {
            return Err(bad("an event is 32 bytes"));
        }
        let u32_at = |o: usize| u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let op = match u32_at(0) {
            1 => EventOp::Connect,
            2 => EventOp::Open,
            3 => EventOp::Tx,
            4 => EventOp::RxRoom,
            5 => EventOp::Shutdown,
            6 => EventOp::Close,
            n => return Err(bad(&format!("unknown event {n}"))),
        };
        let stream = match u16::from_le_bytes([r[12], r[13]]) {
            1 => true,
            2 => false,
            n => return Err(bad(&format!("unknown socket type {n}"))),
        };
        let sock = u32_at(4);
        if sock == 0 {
            return Err(bad("socket 0"));
        }
        Ok(Event {
            op,
            sock,
            pid: u32_at(8),
            stream,
            how: u16::from_le_bytes([r[14], r[15]]),
            addr: Ipv4Addr::new(r[16], r[17], r[18], r[19]),
            port: u16::from_be_bytes([r[20], r[21]]),
        })
    }

    /// The 32-byte record (what the kernel writes; tests feed it back).
    pub fn encode(&self) -> [u8; RECORD] {
        let mut r = [0u8; RECORD];
        let op: u32 = match self.op {
            EventOp::Connect => 1,
            EventOp::Open => 2,
            EventOp::Tx => 3,
            EventOp::RxRoom => 4,
            EventOp::Shutdown => 5,
            EventOp::Close => 6,
        };
        r[0..4].copy_from_slice(&op.to_le_bytes());
        r[4..8].copy_from_slice(&self.sock.to_le_bytes());
        r[8..12].copy_from_slice(&self.pid.to_le_bytes());
        r[12..14].copy_from_slice(&(if self.stream { 1u16 } else { 2 }).to_le_bytes());
        r[14..16].copy_from_slice(&self.how.to_le_bytes());
        r[16..20].copy_from_slice(&self.addr.octets());
        r[20..22].copy_from_slice(&self.port.to_be_bytes());
        r
    }
}

/// A command to the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// A stream connection is up, with this local end.
    Connected {
        /// The socket.
        sock: u32,
        /// What `getsockname` reports.
        local: (Ipv4Addr, u16),
    },
    /// A stream connection is refused with `err` (1..=4095); the region
    /// goes at once and no `Close` follows.
    Refused {
        /// The socket.
        sock: u32,
        /// The errno the program sees.
        err: u32,
    },
    /// Ring indices moved: blocked readers, writers and pollers look again.
    Wake(u32),
    /// The remote end shut its side.
    Eof(u32),
    /// The connection is gone: the program's next call fails with `err`.
    Reset {
        /// The socket.
        sock: u32,
        /// The errno (1..=4095).
        err: u32,
    },
    /// A closed socket is done with: its number and region go.
    Release(u32),
}

impl Command {
    /// The socket it is about.
    pub fn sock(&self) -> u32 {
        match *self {
            Command::Connected { sock, .. } | Command::Refused { sock, .. } | Command::Reset { sock, .. } => sock,
            Command::Wake(s) | Command::Eof(s) | Command::Release(s) => s,
        }
    }

    /// The 32-byte record.
    pub fn encode(&self) -> [u8; RECORD] {
        let mut r = [0u8; RECORD];
        let (op, err, local): (u32, u32, Option<(Ipv4Addr, u16)>) = match *self {
            Command::Connected { local, .. } => (1, 0, Some(local)),
            Command::Refused { err, .. } => (1, err, None),
            Command::Wake(_) => (2, 0, None),
            Command::Eof(_) => (3, 0, None),
            Command::Reset { err, .. } => (4, err, None),
            Command::Release(_) => (5, 0, None),
        };
        r[0..4].copy_from_slice(&op.to_le_bytes());
        r[4..8].copy_from_slice(&self.sock().to_le_bytes());
        r[8..12].copy_from_slice(&err.to_le_bytes());
        if let Some((addr, port)) = local {
            r[12..16].copy_from_slice(&addr.octets());
            r[16..18].copy_from_slice(&port.to_be_bytes());
        }
        r
    }
}

/// A datagram and its far end (the destination in the transmit ring, the
/// source in the receive ring).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Datagram {
    /// The far end's address.
    pub addr: Ipv4Addr,
    /// The far end's port.
    pub port: u16,
    /// The payload (at most [`MAX_DATAGRAM`] bytes).
    pub payload: Vec<u8>,
}

/// The ring bytes a datagram of `len` bytes takes: the header and the
/// payload padded to a multiple of 8.
pub fn record_len(len: usize) -> usize {
    DATAGRAM_HEADER + len.div_ceil(8) * 8
}

/// The region's memory: mapped from the kernel, or private (tests).
#[derive(Debug)]
enum Mem {
    Mapped(sys::Mapping),
    Sim(Arc<Mutex<Vec<u8>>>),
}

impl Mem {
    fn load(&self, word: usize) -> u64 {
        match self {
            Mem::Mapped(m) => m.index(word).load(Ordering::Acquire),
            Mem::Sim(v) => {
                let v = v.lock().unwrap_or_else(|e| e.into_inner());
                let mut b = [0u8; 8];
                b.copy_from_slice(&v[8 * word..8 * word + 8]);
                u64::from_le_bytes(b)
            }
        }
    }

    fn store(&self, word: usize, x: u64) {
        match self {
            Mem::Mapped(m) => m.index(word).store(x, Ordering::Release),
            Mem::Sim(v) => {
                let mut v = v.lock().unwrap_or_else(|e| e.into_inner());
                v[8 * word..8 * word + 8].copy_from_slice(&x.to_le_bytes());
            }
        }
    }

    fn read(&self, off: usize, out: &mut [u8]) {
        match self {
            Mem::Mapped(m) => {
                m.read(off, out);
            }
            Mem::Sim(v) => {
                let v = v.lock().unwrap_or_else(|e| e.into_inner());
                out.copy_from_slice(&v[off..off + out.len()]);
            }
        }
    }

    fn write(&self, off: usize, data: &[u8]) {
        match self {
            Mem::Mapped(m) => {
                m.write(off, data);
            }
            Mem::Sim(v) => {
                let mut v = v.lock().unwrap_or_else(|e| e.into_inner());
                v[off..off + data.len()].copy_from_slice(data);
            }
        }
    }

    /// Copy `out.len()` bytes of the ring at `ring` from free-running
    /// position `pos`, across the wrap.
    fn ring_read(&self, ring: usize, pos: u64, out: &mut [u8]) {
        let at = (pos % RING as u64) as usize;
        let first = (RING - at).min(out.len());
        let (a, b) = out.split_at_mut(first);
        self.read(ring + at, a);
        self.read(ring, b);
    }

    /// Copy `data` into the ring at `ring` from position `pos`.
    fn ring_write(&self, ring: usize, pos: u64, data: &[u8]) {
        let at = (pos % RING as u64) as usize;
        let first = (RING - at).min(data.len());
        self.write(ring + at, &data[..first]);
        self.write(ring, &data[first..]);
    }
}

fn corrupt(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("aetherion-inet: {what}"))
}

/// One provided socket's region, seen from the provider: it takes bytes
/// (or datagrams) out of the transmit ring and puts them into the receive
/// ring. The provider's own two indices are kept here and only ever
/// written to the region, never read back.
#[derive(Debug)]
pub struct Region {
    mem: Mem,
    tx_tail: u64,
    rx_head: u64,
}

impl Region {
    fn new(mem: Mem) -> Self {
        let (tx_tail, rx_head) = (mem.load(TX_TAIL), mem.load(RX_HEAD));
        Self { mem, tx_tail, rx_head }
    }

    /// A region in private memory and the kernel's side of it, for tests.
    pub fn simulated() -> (Region, SimKernel) {
        let v = Arc::new(Mutex::new(vec![0u8; sys::REGION_BYTES]));
        (Region::new(Mem::Sim(Arc::clone(&v))), SimKernel { mem: Mem::Sim(v), tx_head: 0, rx_tail: 0 })
    }

    /// Bytes waiting in the transmit ring.
    pub fn tx_len(&self) -> io::Result<usize> {
        let used = self.mem.load(TX_HEAD).wrapping_sub(self.tx_tail);
        if used > RING as u64 {
            return Err(corrupt("the transmit ring holds more than it can"));
        }
        Ok(used as usize)
    }

    /// Copy the oldest waiting bytes into `out` (as many as there are, at
    /// most `out.len()`), leaving them in the ring.
    pub fn tx_peek(&self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.tx_len()?.min(out.len());
        self.mem.ring_read(TX_AT, self.tx_tail, &mut out[..n]);
        Ok(n)
    }

    /// Take `n` bytes out of the transmit ring (at most what it holds).
    pub fn tx_consume(&mut self, n: usize) -> io::Result<()> {
        if n > self.tx_len()? {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "aetherion-inet: consumed more than was sent"));
        }
        self.tx_tail = self.tx_tail.wrapping_add(n as u64);
        self.mem.store(TX_TAIL, self.tx_tail);
        Ok(())
    }

    /// Take the next whole datagram out of the transmit ring.
    pub fn take_datagram(&mut self) -> io::Result<Option<Datagram>> {
        let held = self.tx_len()?;
        if held < DATAGRAM_HEADER {
            return if held == 0 { Ok(None) } else { Err(corrupt("a datagram record cut short")) };
        }
        let mut h = [0u8; DATAGRAM_HEADER];
        self.mem.ring_read(TX_AT, self.tx_tail, &mut h);
        let len = usize::from(u16::from_le_bytes([h[0], h[1]]));
        if len > MAX_DATAGRAM || record_len(len) > held {
            return Err(corrupt("a datagram record longer than the ring holds"));
        }
        let mut payload = vec![0u8; len];
        self.mem.ring_read(TX_AT, self.tx_tail.wrapping_add(DATAGRAM_HEADER as u64), &mut payload);
        self.tx_consume(record_len(len))?;
        Ok(Some(Datagram {
            addr: Ipv4Addr::new(h[4], h[5], h[6], h[7]),
            port: u16::from_be_bytes([h[2], h[3]]),
            payload,
        }))
    }

    /// Room left in the receive ring.
    pub fn rx_room(&self) -> io::Result<usize> {
        let used = self.rx_head.wrapping_sub(self.mem.load(RX_TAIL));
        if used > RING as u64 {
            return Err(corrupt("the kernel read more of the receive ring than was put in"));
        }
        Ok(RING - used as usize)
    }

    /// Put as much of `data` as fits into the receive ring; how much.
    pub fn rx_push(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.rx_room()?.min(data.len());
        self.mem.ring_write(RX_AT, self.rx_head, &data[..n]);
        self.rx_head = self.rx_head.wrapping_add(n as u64);
        self.mem.store(RX_HEAD, self.rx_head);
        Ok(n)
    }

    /// Put a whole datagram into the receive ring: `false` (nothing put)
    /// if its record does not fit now.
    pub fn put_datagram(&mut self, d: &Datagram) -> io::Result<bool> {
        if d.payload.len() > MAX_DATAGRAM {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "aetherion-inet: datagram too long"));
        }
        let total = record_len(d.payload.len());
        if self.rx_room()? < total {
            return Ok(false);
        }
        let mut rec = vec![0u8; total];
        rec[0..2].copy_from_slice(&(d.payload.len() as u16).to_le_bytes());
        rec[2..4].copy_from_slice(&d.port.to_be_bytes());
        rec[4..8].copy_from_slice(&d.addr.octets());
        rec[DATAGRAM_HEADER..DATAGRAM_HEADER + d.payload.len()].copy_from_slice(&d.payload);
        self.mem.ring_write(RX_AT, self.rx_head, &rec);
        self.rx_head = self.rx_head.wrapping_add(total as u64);
        self.mem.store(RX_HEAD, self.rx_head);
        Ok(true)
    }
}

/// The kernel's side of a [`Region::simulated`] region: what a program's
/// `send` and `recv` do to it.
#[derive(Debug)]
pub struct SimKernel {
    mem: Mem,
    tx_head: u64,
    rx_tail: u64,
}

impl SimKernel {
    fn tx_room(&self) -> usize {
        RING - self.tx_head.wrapping_sub(self.mem.load(TX_TAIL)).min(RING as u64) as usize
    }

    /// A program sends: as much of `data` as fits; how much.
    pub fn send(&mut self, data: &[u8]) -> usize {
        let n = self.tx_room().min(data.len());
        self.mem.ring_write(TX_AT, self.tx_head, &data[..n]);
        self.tx_head = self.tx_head.wrapping_add(n as u64);
        self.mem.store(TX_HEAD, self.tx_head);
        n
    }

    /// A program sends a datagram: `false` if its record does not fit.
    pub fn send_datagram(&mut self, d: &Datagram) -> bool {
        let total = record_len(d.payload.len());
        if d.payload.len() > MAX_DATAGRAM || self.tx_room() < total {
            return false;
        }
        let mut rec = vec![0u8; total];
        rec[0..2].copy_from_slice(&(d.payload.len() as u16).to_le_bytes());
        rec[2..4].copy_from_slice(&d.port.to_be_bytes());
        rec[4..8].copy_from_slice(&d.addr.octets());
        rec[DATAGRAM_HEADER..DATAGRAM_HEADER + d.payload.len()].copy_from_slice(&d.payload);
        self.send(&rec) == total
    }

    /// Bytes the provider has not taken yet.
    pub fn unsent(&self) -> usize {
        self.tx_head.wrapping_sub(self.mem.load(TX_TAIL)) as usize
    }

    /// A program receives: everything the provider put in.
    pub fn recv(&mut self) -> Vec<u8> {
        let avail = self.mem.load(RX_HEAD).wrapping_sub(self.rx_tail).min(RING as u64) as usize;
        let mut out = vec![0u8; avail];
        self.mem.ring_read(RX_AT, self.rx_tail, &mut out);
        self.rx_tail = self.rx_tail.wrapping_add(avail as u64);
        self.mem.store(RX_TAIL, self.rx_tail);
        out
    }

    /// A program receives one datagram.
    pub fn recv_datagram(&mut self) -> Option<Datagram> {
        let avail = self.mem.load(RX_HEAD).wrapping_sub(self.rx_tail) as usize;
        if avail < DATAGRAM_HEADER {
            return None;
        }
        let mut h = [0u8; DATAGRAM_HEADER];
        self.mem.ring_read(RX_AT, self.rx_tail, &mut h);
        let len = usize::from(u16::from_le_bytes([h[0], h[1]]));
        let mut payload = vec![0u8; len];
        self.mem.ring_read(RX_AT, self.rx_tail.wrapping_add(DATAGRAM_HEADER as u64), &mut payload);
        self.rx_tail = self.rx_tail.wrapping_add(record_len(len) as u64);
        self.mem.store(RX_TAIL, self.rx_tail);
        Some(Datagram { addr: Ipv4Addr::new(h[4], h[5], h[6], h[7]), port: u16::from_be_bytes([h[2], h[3]]), payload })
    }
}

/// The provider seat: an open `/dev/aetherion-inet`.
#[derive(Debug)]
pub struct Provider {
    file: File,
}

impl Provider {
    /// Register as the provider. `EACCES`: no EXECUTE on the
    /// `InetProvider` capability; `EBUSY`: another provider is registered;
    /// `NotFound`: a kernel without the device.
    pub fn open() -> io::Result<Provider> {
        let nonblock = i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).unwrap_or(0);
        let file = OpenOptions::new().read(true).write(true).custom_flags(nonblock).open(DEVICE)?;
        Ok(Provider { file })
    }

    /// Every queued event, oldest first (none: an empty list).
    pub fn events(&mut self) -> io::Result<Vec<Event>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * RECORD];
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for r in buf[..n - n % RECORD].chunks(RECORD) {
                        out.push(Event::decode(r)?);
                    }
                    if n < buf.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Send `cmds` in one write: the kernel checks them all before it
    /// applies any (`EINVAL`, `ENOENT`: none applied).
    pub fn send(&mut self, cmds: &[Command]) -> io::Result<()> {
        if cmds.is_empty() {
            return Ok(());
        }
        let buf: Vec<u8> = cmds.iter().flat_map(|c| c.encode()).collect();
        let n = self.file.write(&buf)?;
        if n != buf.len() {
            return Err(io::Error::other("aetherion-inet: a command write was cut short"));
        }
        Ok(())
    }

    /// Map socket `sock`'s region.
    pub fn region(&self, sock: u32) -> io::Result<Region> {
        Ok(Region::new(Mem::Mapped(sys::Mapping::map(self.file.as_fd(), sock)?)))
    }
}

impl crate::poll::sealed::Source for Provider {
    fn source_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl crate::poll::Pollable for Provider {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_match_the_abi() {
        let e = Event {
            op: EventOp::Connect,
            sock: 3,
            pid: 77,
            stream: true,
            how: 0,
            addr: Ipv4Addr::new(10, 0, 2, 10),
            port: 443,
        };
        let r = e.encode();
        assert_eq!(&r[0..4], &1u32.to_le_bytes());
        assert_eq!(&r[16..22], &[10, 0, 2, 10, 0x01, 0xbb]);
        assert_eq!(Event::decode(&r).expect("decodes"), e);
        let mut bad = r;
        bad[0] = 9;
        assert!(Event::decode(&bad).is_err());
        let mut bad = r;
        bad[12] = 3;
        assert!(Event::decode(&bad).is_err());
        assert!(Event::decode(&r[..31]).is_err());

        let c = Command::Connected { sock: 3, local: (Ipv4Addr::new(10, 0, 2, 15), 49200) };
        let r = c.encode();
        assert_eq!(&r[0..12], &[1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&r[12..18], &[10, 0, 2, 15, 0xc0, 0x30]);
        let r = Command::Refused { sock: 4, err: errno::ECONNREFUSED }.encode();
        assert_eq!(&r[0..12], &[1, 0, 0, 0, 4, 0, 0, 0, 111, 0, 0, 0]);
        assert_eq!(Command::Release(9).encode()[0], 5);
        assert_eq!(Command::Reset { sock: 1, err: errno::ECONNRESET }.encode()[8], 104);
    }

    #[test]
    fn stream_rings_wrap() {
        let (mut region, mut kernel) = Region::simulated();
        assert_eq!(region.tx_len().expect("ok"), 0);
        // Fill most of the ring, drain it, then wrap.
        let big: Vec<u8> = (0..60000u32).map(|i| i as u8).collect();
        assert_eq!(kernel.send(&big), 60000);
        assert_eq!(kernel.send(&big), RING - 60000, "only what fits");
        let mut out = vec![0u8; 70000];
        assert_eq!(region.tx_peek(&mut out).expect("peek"), RING);
        assert_eq!(&out[..60000], &big[..]);
        region.tx_consume(RING).expect("consume");
        assert_eq!(kernel.unsent(), 0);
        assert_eq!(kernel.send(b"across the end"), 14);
        let mut out = [0u8; 14];
        assert_eq!(region.tx_peek(&mut out).expect("peek"), 14);
        assert_eq!(&out, b"across the end");
        region.tx_consume(14).expect("consume");
        assert!(region.tx_consume(1).is_err());

        assert_eq!(region.rx_push(&big).expect("push"), 60000);
        assert_eq!(region.rx_room().expect("room"), RING - 60000);
        assert_eq!(kernel.recv(), big);
        assert_eq!(region.rx_push(b"wrapped reply").expect("push"), 13);
        assert_eq!(kernel.recv(), b"wrapped reply");
        assert_eq!(region.rx_room().expect("room"), RING);
    }

    #[test]
    fn datagram_records() {
        assert_eq!(record_len(0), 8);
        assert_eq!(record_len(1), 16);
        assert_eq!(record_len(8), 16);
        assert_eq!(record_len(9), 24);
        let (mut region, mut kernel) = Region::simulated();
        let d = Datagram { addr: Ipv4Addr::new(10, 0, 2, 10), port: 7, payload: b"hello".to_vec() };
        assert!(kernel.send_datagram(&d));
        assert!(kernel.send_datagram(&Datagram { payload: Vec::new(), ..d.clone() }));
        assert_eq!(region.take_datagram().expect("ok"), Some(d.clone()));
        assert_eq!(region.take_datagram().expect("ok").map(|d| d.payload.len()), Some(0));
        assert_eq!(region.take_datagram().expect("ok"), None);
        assert!(region.put_datagram(&d).expect("fits"));
        assert_eq!(kernel.recv_datagram(), Some(d.clone()));
        // A record that does not fit is not put at all.
        let big = Datagram { payload: vec![7; 40000], ..d.clone() };
        assert!(region.put_datagram(&big).expect("fits"));
        assert!(!region.put_datagram(&big).expect("checked"), "no room for a second");
        assert_eq!(kernel.recv_datagram().map(|d| d.payload.len()), Some(40000));
        assert!(region.put_datagram(&big).expect("fits now"));
    }

    #[test]
    fn corrupt_indices_are_errors() {
        let (region, kernel) = Region::simulated();
        kernel.mem.store(TX_HEAD, RING as u64 + 1);
        assert!(region.tx_len().is_err());
        kernel.mem.store(TX_HEAD, 0);
        kernel.mem.store(RX_TAIL, 5);
        assert!(region.rx_room().is_err(), "the kernel read past the head");
    }

    #[test]
    fn open_off_aetherion() {
        // No device on a Linux host (or no permission): an error, never a panic.
        if std::path::Path::new(DEVICE).exists() {
            return;
        }
        assert!(Provider::open().is_err());
    }
}
