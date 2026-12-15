// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! `/dev/aetherion-net` (Aetherion v3.2.0+): the ioctls and a raw lane's three
//! shared mappings, written from the ABI document (`docs/abi/aetherion-net.md`
//! in the pinned kernel) alone; no Aetherion crate is linked.
//!
//! Lane memory is shared with the kernel, which writes the completion queue
//! and the receive slots while this process runs. None of it ever becomes a
//! Rust reference or slice except the ring's four 64-bit indices, which are
//! only accessed as [`AtomicU64`] (the ABI requires 64-bit atomic accesses
//! of them from both sides). Entries and slots are copied with volatile
//! reads and written with volatile or raw copies, always within bounds
//! checked against the geometry the kernel reported and the lengths mapped.

use std::io;
use std::os::fd::{BorrowedFd, FromRawFd as _, OwnedFd, RawFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::ioctl::{Getter, Ioctl, IoctlOutput, NoArg, Opcode, Setter, Updater, ioctl, opcode};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

const fn read<T>(nr: u8) -> Opcode {
    opcode::read::<T>(b'N', nr)
}
const fn write<T>(nr: u8) -> Opcode {
    opcode::write::<T>(b'N', nr)
}
const fn rw<T>(nr: u8) -> Opcode {
    opcode::read_write::<T>(b'N', nr)
}

const STATUS: Opcode = read::<[u64; 3]>(0x01);
const OPEN: Opcode = write::<[u8; 64]>(0x02);
const INFO: Opcode = read::<[u8; 48]>(0x03);
const ENTER: Opcode = opcode::none(b'N', 0x04);
const NIC_INFO: Opcode = rw::<[u8; 48]>(0x05);
const POLICY_ADD: Opcode = rw::<[u8; 96]>(0x06);
const POLICY_DEL: Opcode = write::<u64>(0x07);
const POLICY_LIST: Opcode = rw::<[u8; 16]>(0x08);
const SET_IPV4: Opcode = write::<[u8; 16]>(0x09);

/// Bytes of one rule record.
pub(crate) const RULE_BYTES: usize = 96;
/// Most rules `POLICY_LIST` returns.
pub(crate) const MAX_RULES: usize = 64;
/// Bytes of one transmit or receive slot.
pub(crate) const SLOT: usize = 2048;
/// Offset of a received frame in its slot (raw lanes).
pub(crate) const RX_FRAME: usize = 16;
/// Mapping offsets of the three areas.
const RING_OFF: u64 = 0;
const TX_OFF: u64 = 1 << 32;
const RX_OFF: u64 = 2 << 32;
/// Size of a queue header (tail at 0, head at 64).
const QUEUE_HEADER: usize = 128;
/// Submission and completion entry sizes.
const SQE: usize = 32;
const CQE: usize = 16;

fn ioctl_err(e: rustix::io::Errno) -> io::Error {
    io::Error::from(e)
}

/// `STATUS`: `[nics, streams, blocked]`.
pub(crate) fn status(fd: BorrowedFd<'_>) -> io::Result<[u64; 3]> {
    // SAFETY: STATUS writes exactly three u64 (the size in the opcode) into
    // the `[u64; 3]` the Getter owns for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Getter::<STATUS, [u64; 3]>::new()) };
    r.map_err(ioctl_err)
}

/// `NIC_INFO`: the 48-byte record for `nic` (the caller decodes it).
pub(crate) fn nic_info(fd: BorrowedFd<'_>, nic: u32) -> io::Result<[u8; 48]> {
    let mut rec = [0u8; 48];
    rec[..4].copy_from_slice(&nic.to_le_bytes());
    // SAFETY: NIC_INFO reads and writes exactly 48 bytes (the opcode's
    // size) through a pointer to `rec`, which lives for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<NIC_INFO, [u8; 48]>::new(&mut rec)) };
    r.map_err(ioctl_err)?;
    Ok(rec)
}

/// `POLICY_ADD`: the 96-byte rule in, the kernel's record back.
pub(crate) fn policy_add(fd: BorrowedFd<'_>, rule: &mut [u8; RULE_BYTES]) -> io::Result<()> {
    // SAFETY: POLICY_ADD reads and writes exactly 96 bytes through a pointer
    // to `rule`, which the caller lends for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<POLICY_ADD, [u8; RULE_BYTES]>::new(rule)) };
    r.map_err(ioctl_err)
}

/// `POLICY_DEL`: remove rule `id`.
pub(crate) fn policy_del(fd: BorrowedFd<'_>, id: u64) -> io::Result<()> {
    // SAFETY: POLICY_DEL reads one u64 through a pointer to the Setter's own
    // value, alive for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Setter::<POLICY_DEL, u64>::new(id)) };
    r.map_err(ioctl_err)
}

/// `POLICY_LIST`: the rule records in evaluation order (at most
/// [`MAX_RULES`]) and the table's rule count.
pub(crate) fn policy_list(fd: BorrowedFd<'_>) -> io::Result<(Vec<[u8; RULE_BYTES]>, u32)> {
    let mut buf = vec![[0u8; RULE_BYTES]; MAX_RULES];
    let mut list = [0u8; 16];
    list[..8].copy_from_slice(&(buf.as_mut_ptr() as u64).to_le_bytes());
    list[8..12].copy_from_slice(&(MAX_RULES as u32).to_le_bytes());
    // SAFETY: POLICY_LIST reads and writes the 16-byte list record (a
    // pointer to `list`, alive for the call), and writes at most `capacity`
    // = MAX_RULES records of 96 bytes to `buf`'s heap memory, which holds
    // exactly MAX_RULES * 96 bytes and is neither moved nor borrowed until
    // the call returns.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, Updater::<POLICY_LIST, [u8; 16]>::new(&mut list)) };
    r.map_err(ioctl_err)?;
    let count = u32::from_le_bytes([list[12], list[13], list[14], list[15]]);
    buf.truncate((count as usize).min(MAX_RULES));
    Ok((buf, count))
}

/// The `OPEN` ioctl: unlike the stock rustix helpers it keeps the call's
/// return value, the new lane descriptor.
struct OpenLane([u8; 64]);

// SAFETY: `opcode` is OPEN, whose argument is the 64-byte record `as_ptr`
// points to (owned by `self`, alive for the call); the kernel only reads it
// (`IS_MUTATING` false). On success the return value is a new descriptor
// the kernel just installed for this process, which `output_from_ptr` takes
// ownership of exactly once.
#[allow(unsafe_code)]
unsafe impl Ioctl for OpenLane {
    type Output = OwnedFd;
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        OPEN
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        self.0.as_mut_ptr().cast()
    }

    // SAFETY: called by rustix only after a successful OPEN, with its
    // return value: a fresh descriptor nobody else owns.
    #[allow(unsafe_code)]
    unsafe fn output_from_ptr(out: IoctlOutput, _: *mut std::ffi::c_void) -> rustix::io::Result<OwnedFd> {
        if out < 0 {
            return Err(rustix::io::Errno::BADF);
        }
        // SAFETY: see above: `out` is a descriptor this process owns and
        // nothing else will close.
        #[allow(unsafe_code)]
        let fd = unsafe { OwnedFd::from_raw_fd(out as RawFd) };
        Ok(fd)
    }
}

/// `OPEN` a raw lane (`mode` 1, `receive` 1) on `nic`.
pub(crate) fn open_raw(fd: BorrowedFd<'_>, nic: u32) -> io::Result<OwnedFd> {
    let mut rec = [0u8; 64];
    rec[..4].copy_from_slice(&nic.to_le_bytes());
    rec[12] = 1; // receive
    rec[48] = 1; // mode: raw
    // SAFETY: see `OpenLane`: the record is owned by the value passed in and
    // read by the kernel during the call only.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(fd, OpenLane(rec)) };
    r.map_err(ioctl_err)
}

/// `INFO` on a lane: the 48-byte geometry record.
pub(crate) fn lane_info(lane: BorrowedFd<'_>) -> io::Result<[u8; 48]> {
    // SAFETY: INFO writes exactly 48 bytes into the Getter's `[u8; 48]`.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(lane, Getter::<INFO, [u8; 48]>::new()) };
    r.map_err(ioctl_err)
}

/// `ENTER` on a lane: wake the kernel's data plane.
pub(crate) fn enter(lane: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: ENTER takes no argument.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(lane, NoArg::<ENTER>::new()) };
    r.map_err(ioctl_err)
}

/// `SET_IPV4` on a raw lane.
pub(crate) fn set_ipv4(lane: BorrowedFd<'_>, addr: [u8; 4], gw_mac: [u8; 6]) -> io::Result<()> {
    let mut rec = [0u8; 16];
    rec[..4].copy_from_slice(&addr);
    rec[4..10].copy_from_slice(&gw_mac);
    // SAFETY: SET_IPV4 reads exactly 16 bytes through a pointer to the
    // Setter's own value, alive for the call.
    #[allow(unsafe_code)]
    let r = unsafe { ioctl(lane, Setter::<SET_IPV4, [u8; 16]>::new(rec)) };
    r.map_err(ioctl_err)
}

/// A lane's geometry (`INFO`), checked for consistency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub(crate) sq_entries: u64,
    pub(crate) cq_entries: u64,
    pub(crate) cq_offset: usize,
    pub(crate) ring_bytes: usize,
    pub(crate) tx_bytes: usize,
    pub(crate) rx_bytes: usize,
    pub(crate) stream: u64,
}

impl Geometry {
    /// Decode and check an `INFO` record: power-of-two queue sizes, queues
    /// inside the ring and apart, whole slots, a receive area (raw lanes
    /// always have one).
    pub(crate) fn decode(r: &[u8; 48]) -> io::Result<Self> {
        let u32_at = |o: usize| u64::from(u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]));
        let u64_at = |o: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&r[o..o + 8]);
            u64::from_le_bytes(b)
        };
        let size = |v: u64| usize::try_from(v).map_err(|_| io::Error::other("lane geometry out of range"));
        let g = Self {
            sq_entries: u32_at(0),
            cq_entries: u32_at(4),
            cq_offset: size(u64_at(8))?,
            ring_bytes: size(u64_at(16))?,
            tx_bytes: size(u64_at(24))?,
            rx_bytes: size(u64_at(32))?,
            stream: u64_at(40),
        };
        let pow2 = |n: u64| n > 0 && n.is_power_of_two() && n <= 4096;
        let sq_end = QUEUE_HEADER + g.sq_entries as usize * SQE;
        let cq_end = g.cq_offset.checked_add(QUEUE_HEADER + g.cq_entries as usize * CQE);
        let ok = pow2(g.sq_entries)
            && pow2(g.cq_entries)
            && g.cq_offset.is_multiple_of(64)
            && sq_end <= g.cq_offset
            && cq_end.is_some_and(|e| e <= g.ring_bytes)
            && g.ring_bytes <= 1 << 20
            && g.tx_bytes >= SLOT
            && g.tx_bytes.is_multiple_of(SLOT)
            && g.tx_bytes <= 1 << 24
            && g.rx_bytes >= SLOT
            && g.rx_bytes.is_multiple_of(SLOT)
            && g.rx_bytes <= 1 << 24;
        if ok { Ok(g) } else { Err(io::Error::other("the kernel reported an inconsistent lane geometry")) }
    }
}

/// One mapping of a lane descriptor, unmapped on drop. Never turned into a
/// Rust reference or slice (the kernel writes it concurrently).
struct Area {
    ptr: NonNull<u8>,
    bytes: usize,
}

impl Area {
    fn map(lane: BorrowedFd<'_>, bytes: usize, offset: u64, writable: bool) -> io::Result<Self> {
        let prot = if writable { ProtFlags::READ | ProtFlags::WRITE } else { ProtFlags::READ };
        // SAFETY: a fresh shared mapping of the lane at an address the
        // kernel chooses (null hint, no MAP_FIXED), so it cannot overlap or
        // replace existing memory; never executable.
        #[allow(unsafe_code)]
        let r = unsafe { mmap(std::ptr::null_mut(), bytes, prot, MapFlags::SHARED, lane, offset) };
        let p = r.map_err(io::Error::from)?;
        let ptr = NonNull::new(p.cast::<u8>()).ok_or_else(|| io::Error::other("mmap returned null"))?;
        Ok(Self { ptr, bytes })
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        // SAFETY: exactly the mapping `map` created; no pointer into it
        // outlives the owning `LaneMem` (every access copies in or out).
        #[allow(unsafe_code)]
        let _ = unsafe { munmap(self.ptr.as_ptr().cast(), self.bytes) };
    }
}

/// A submission (opcode, flags, len, user data, slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Submission {
    pub(crate) opcode: u16,
    pub(crate) len: u32,
    pub(crate) user_data: u64,
    pub(crate) slot: u64,
}

/// A lane's ring, transmit and receive areas.
pub(crate) struct LaneMem {
    geo: Geometry,
    ring: Area,
    tx: Area,
    rx: Area,
    sq_tail: u64,
    cq_head: u64,
}

impl std::fmt::Debug for LaneMem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneMem").field("geo", &self.geo).field("sq_tail", &self.sq_tail).finish()
    }
}

// SAFETY: the areas are plain shared memory owned by this value; moving it
// to another thread moves the only handle to them. Not `Sync`: every
// access goes through `&mut self`.
#[allow(unsafe_code)]
unsafe impl Send for LaneMem {}

impl LaneMem {
    /// Map a lane described by `geo`.
    pub(crate) fn map(lane: BorrowedFd<'_>, geo: Geometry) -> io::Result<Self> {
        let ring = Area::map(lane, geo.ring_bytes, RING_OFF, true)?;
        let tx = Area::map(lane, geo.tx_bytes, TX_OFF, true)?;
        let rx = Area::map(lane, geo.rx_bytes, RX_OFF, false)?;
        Ok(Self { geo, ring, tx, rx, sq_tail: 0, cq_head: 0 })
    }

    pub(crate) fn geometry(&self) -> Geometry {
        self.geo
    }

    /// The ring index at byte `at` (one of the four, 8-aligned, in bounds).
    fn index(&self, at: usize) -> &AtomicU64 {
        debug_assert!(at % 8 == 0 && at + 8 <= self.ring.bytes);
        // SAFETY: `at` is one of the four index offsets (0, 64, cq_offset,
        // cq_offset + 64), all inside the live ring mapping (Geometry::
        // decode checked `cq_offset + 128 <= ring_bytes`) and 8-aligned (the
        // mapping is page aligned, `cq_offset` a multiple of 64). Both sides
        // access these words only atomically (the ABI's rule), so a shared
        // `&AtomicU64` to them is sound; the borrow cannot outlive `self`,
        // which owns the mapping.
        #[allow(unsafe_code)]
        let a = unsafe { AtomicU64::from_ptr(self.ring.ptr.as_ptr().add(at).cast::<u64>()) };
        a
    }

    /// Queue a submission; `false` if the SQ is full (or corrupt).
    pub(crate) fn submit(&mut self, s: Submission) -> bool {
        let head = self.index(64).load(Ordering::Acquire);
        let used = self.sq_tail.wrapping_sub(head);
        if used >= self.geo.sq_entries {
            return false;
        }
        let at = QUEUE_HEADER + (self.sq_tail & (self.geo.sq_entries - 1)) as usize * SQE;
        let words = [
            u64::from(s.opcode) | (u64::from(s.len) << 32), // opcode, flags 0, len
            s.user_data,
            s.slot,
            0, // arg
        ];
        let base = self.ring.ptr.as_ptr();
        // SAFETY: `at .. at + 32` is the SQ slot `sq_tail & (entries - 1)`,
        // inside the ring mapping before the CQ (Geometry::decode checked
        // `128 + entries * 32 <= cq_offset`), 8-aligned. The kernel reads
        // only entries below the published tail, and this one is above it
        // until the release store below, so nothing reads it concurrently;
        // written with volatile stores, no reference created.
        #[allow(unsafe_code)]
        unsafe {
            for (i, w) in words.iter().enumerate() {
                base.add(at + i * 8).cast::<u64>().write_volatile(*w);
            }
        }
        self.sq_tail = self.sq_tail.wrapping_add(1);
        self.index(0).store(self.sq_tail, Ordering::Release);
        true
    }

    /// The next completion (`user_data`, `result`). `Err` if the kernel's
    /// tail is impossible (more than the queue holds).
    pub(crate) fn complete(&mut self) -> io::Result<Option<(u64, i64)>> {
        let cq = self.geo.cq_offset;
        let tail = self.index(cq).load(Ordering::Acquire);
        let avail = tail.wrapping_sub(self.cq_head);
        if avail == 0 {
            return Ok(None);
        }
        if avail > self.geo.cq_entries {
            return Err(io::Error::other("lane completion queue is corrupt"));
        }
        let at = cq + QUEUE_HEADER + (self.cq_head & (self.geo.cq_entries - 1)) as usize * CQE;
        let base = self.ring.ptr.as_ptr();
        let (user_data, result): (u64, i64);
        // SAFETY: `at .. at + 16` is a CQ entry inside the ring mapping
        // (Geometry::decode checked the CQ's extent), 8-aligned. It is below
        // the tail the kernel published with a release store (acquired
        // above), so it is complete; the kernel does not rewrite it until
        // the head moves past it. Read with volatile loads into locals.
        #[allow(unsafe_code)]
        unsafe {
            user_data = base.add(at).cast::<u64>().read_volatile();
            result = base.add(at + 8).cast::<i64>().read_volatile();
        }
        self.cq_head = self.cq_head.wrapping_add(1);
        self.index(cq + 64).store(self.cq_head, Ordering::Release);
        Ok(Some((user_data, result)))
    }

    /// Transmit slots.
    pub(crate) fn tx_slots(&self) -> usize {
        self.tx.bytes / SLOT
    }

    /// Receive slots.
    pub(crate) fn rx_slots(&self) -> usize {
        self.rx.bytes / SLOT
    }

    /// Copy `frame` (at most a slot) to the start of transmit slot `slot`.
    pub(crate) fn write_tx(&mut self, slot: usize, frame: &[u8]) -> bool {
        if slot >= self.tx_slots() || frame.len() > SLOT {
            return false;
        }
        // SAFETY: `slot * SLOT .. + frame.len()` lies inside the live
        // read-write TX mapping (checked above). The caller writes only a
        // slot it owns (no submission in flight for it), which the kernel
        // does not read; raw copy, no reference to the shared memory.
        #[allow(unsafe_code)]
        unsafe {
            std::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx.ptr.as_ptr().add(slot * SLOT), frame.len());
        }
        true
    }

    /// Copy `len` bytes at offset `off` of receive slot `slot`, if inside it.
    pub(crate) fn read_rx(&self, slot: usize, off: usize, len: usize) -> Option<Vec<u8>> {
        if slot >= self.rx_slots() || off.checked_add(len).is_none_or(|e| e > SLOT) {
            return None;
        }
        let mut out = vec![0u8; len];
        let base = self.rx.ptr.as_ptr();
        // SAFETY: `slot * SLOT + off .. + len` lies inside the live
        // read-only RX mapping (checked above). The kernel filled the slot
        // before it published the completion and does not write it again
        // until the slot is recycled, but it is shared memory, so it is
        // copied with volatile byte reads into private memory.
        #[allow(unsafe_code)]
        unsafe {
            for (i, b) in out.iter_mut().enumerate() {
                *b = base.add(slot * SLOT + off + i).read_volatile();
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_match_the_abi() {
        assert_eq!(STATUS, 0x8018_4E01);
        assert_eq!(OPEN, 0x4040_4E02);
        assert_eq!(INFO, 0x8030_4E03);
        assert_eq!(ENTER, 0x0000_4E04);
        assert_eq!(NIC_INFO, 0xC030_4E05);
        assert_eq!(POLICY_ADD, 0xC060_4E06);
        assert_eq!(POLICY_DEL, 0x4008_4E07);
        assert_eq!(POLICY_LIST, 0xC010_4E08);
        assert_eq!(SET_IPV4, 0x4010_4E09);
    }

    #[test]
    fn geometry_checks() {
        let mut r = [0u8; 48];
        let put = |r: &mut [u8; 48], o: usize, v: u64, n: usize| r[o..o + n].copy_from_slice(&v.to_le_bytes()[..n]);
        put(&mut r, 0, 64, 4);
        put(&mut r, 4, 128, 4);
        put(&mut r, 8, 2176, 8);
        put(&mut r, 16, 8192, 8);
        put(&mut r, 24, 65536, 8);
        put(&mut r, 32, 131072, 8);
        put(&mut r, 40, 7, 8);
        let g = Geometry::decode(&r).expect("v3.2.0 geometry");
        assert_eq!((g.sq_entries, g.cq_entries, g.cq_offset, g.stream), (64, 128, 2176, 7));
        let mut bad = r;
        put(&mut bad, 8, 2048, 8); // CQ overlaps the SQ
        assert!(Geometry::decode(&bad).is_err());
        let mut bad = r;
        put(&mut bad, 4, 100, 4); // not a power of two
        assert!(Geometry::decode(&bad).is_err());
        let mut bad = r;
        put(&mut bad, 16, 4096, 8); // CQ past the ring
        assert!(Geometry::decode(&bad).is_err());
        let mut bad = r;
        put(&mut bad, 32, 0, 8); // no receive area
        assert!(Geometry::decode(&bad).is_err());
    }
}
