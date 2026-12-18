// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Raw system calls for the kernel conformance probe (`compat-probe`):
//! calls Sovereign's own programs do not make, issued here by number so a
//! probe exercises exactly the call a foreign Linux program makes (rustix
//! has no wrapper for several of them, and one that falls back would hide
//! the answer). Each wrapper builds its arguments from live values of its
//! own (or takes integers alone) and is safe for every input.
//!
//! Also the one signal handler of the SDK: an `extern "C"` function that
//! records which signals arrived in an atomic mask, installed with the C
//! library's `signal()` (musl's sets `SA_RESTART` and its own restorer).

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering};

const SYS_MSYNC: usize = 26;
const SYS_MINCORE: usize = 27;
const SYS_MADVISE: usize = 28;
const SYS_RT_SIGPROCMASK: usize = 14;
const SYS_GETPID: usize = 39;
const SYS_KILL: usize = 62;
const SYS_FCNTL: usize = 72;
const SYS_GETTID: usize = 186;
const SYS_TKILL: usize = 200;
const SYS_WAITID: usize = 247;
const SYS_RT_SIGSUSPEND: usize = 130;
const SYS_PRCTL: usize = 157;
const SYS_RECVMMSG: usize = 299;
const SYS_SENDMMSG: usize = 307;
const SYS_MEMBARRIER: usize = 324;
const SYS_PWRITEV2: usize = 328;
const SYS_CLOSE_RANGE: usize = 436;
const SYS_EPOLL_PWAIT2: usize = 441;
const SYS_LANDLOCK_CREATE_RULESET: usize = 444;
const SYS_LANDLOCK_ADD_RULE: usize = 445;
const SYS_LANDLOCK_RESTRICT_SELF: usize = 446;

const PAGE: usize = 4096;

/// `syscall(nr, a1..a6)`: the return value, or the errno.
///
/// Private to this module. Every caller passes integers, or pointers to
/// memory it owns, sized for what the call reads or writes, and keeps
/// alive and unborrowed until this returns (each says so where it calls).
#[cfg(target_arch = "x86_64")]
fn syscall(nr: usize, a: [usize; 6]) -> io::Result<usize> {
    let ret: isize;
    // SAFETY: the x86-64 Linux system call ABI: number in rax, arguments in
    // rdi, rsi, rdx, r10, r8, r9; the kernel clobbers rcx and r11 and
    // returns in rax. No stack is used. The block may read or write memory
    // (no `nomem`/`readonly`): only the buffers the callers in this module
    // pass, which they own and keep alive for the call (see each caller).
    #[allow(unsafe_code)]
    unsafe {
        std::arch::asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a[0],
            in("rsi") a[1],
            in("rdx") a[2],
            in("r10") a[3],
            in("r8") a[4],
            in("r9") a[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    if (-4095..0).contains(&ret) { Err(io::Error::from_raw_os_error(-ret as i32)) } else { Ok(ret as usize) }
}

#[cfg(not(target_arch = "x86_64"))]
fn syscall(_: usize, _: [usize; 6]) -> io::Result<usize> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `mincore` of one page of this process's heap that was just written:
/// the page's residency byte.
pub(crate) fn mincore_touched() -> io::Result<u8> {
    let mut heap = vec![0u8; 2 * PAGE];
    let base = heap.as_ptr() as usize;
    let off = (PAGE - base % PAGE) % PAGE;
    heap[off] = 1;
    std::hint::black_box(&mut heap);
    let mut vec = [0u8; 1];
    // `off + PAGE <= 2 * PAGE`: the page lies inside `heap`, which is alive
    // and not borrowed across the call (mincore only reads the page tables);
    // the kernel writes one byte to `vec`, which holds one.
    syscall(SYS_MINCORE, [base + off, PAGE, vec.as_mut_ptr() as usize, 0, 0, 0])?;
    Ok(vec[0])
}

/// `mincore(0, 4096, ..)`: page 0 is never mapped.
pub(crate) fn mincore_page_zero() -> io::Result<()> {
    let mut vec = [0u8; 1];
    // The kernel writes at most one byte (one page asked) to `vec`.
    syscall(SYS_MINCORE, [0, PAGE, vec.as_mut_ptr() as usize, 0, 0, 0]).map(|_| ())
}

/// `madvise(0, 4096, MADV_NORMAL)`: advice that changes nothing, on a page
/// that is never mapped.
pub(crate) fn madvise_page_zero() -> io::Result<()> {
    syscall(SYS_MADVISE, [0, PAGE, 0, 0, 0, 0]).map(|_| ())
}

/// `msync(0, 4096, MS_ASYNC)`.
pub(crate) fn msync_page_zero() -> io::Result<()> {
    syscall(SYS_MSYNC, [0, PAGE, 1, 0, 0, 0]).map(|_| ())
}

/// `close_range(fd, fd, 0)` of a descriptor this process owns; whether it is
/// closed afterwards (`F_GETFD` answers `EBADF`). If the call fails, the
/// descriptor is closed by its `OwnedFd` as usual.
pub(crate) fn close_range_one(fd: OwnedFd) -> io::Result<bool> {
    let raw = fd.into_raw_fd();
    match syscall(SYS_CLOSE_RANGE, [raw as usize, raw as usize, 0, 0, 0, 0]) {
        Ok(_) => Ok(fcntl_getfd(raw).is_err()),
        Err(e) => {
            // SAFETY: `raw` came from `into_raw_fd` above and the call that
            // could have closed it failed, so this process still owns it and
            // nothing else holds it: the OwnedFd takes it back to close it.
            #[allow(unsafe_code)]
            drop(unsafe { OwnedFd::from_raw_fd(raw) });
            Err(e)
        }
    }
}

/// `fcntl(fd, F_GETFD)`: integers only, no effect.
fn fcntl_getfd(fd: RawFd) -> io::Result<usize> {
    syscall(SYS_FCNTL, [fd as usize, 1, 0, 0, 0, 0])
}

/// `epoll_pwait2(epfd, events, 4, {0, 0}, NULL, 8)`: the number of ready
/// events (the timeout is zero: it never blocks).
pub(crate) fn epoll_pwait2_now(epfd: BorrowedFd<'_>) -> io::Result<usize> {
    // x86-64's `struct epoll_event` is packed: 12 bytes.
    let mut events = [0u8; 12 * 4];
    let timeout = [0i64; 2];
    // The kernel writes at most 4 events (48 bytes) to `events` and reads
    // the 16-byte `timeout`; both are locals alive for the call.
    syscall(
        SYS_EPOLL_PWAIT2,
        [epfd.as_raw_fd() as usize, events.as_mut_ptr() as usize, 4, timeout.as_ptr() as usize, 0, 8],
    )
}

/// `membarrier(MEMBARRIER_CMD_QUERY, 0, 0)`: the supported commands.
pub(crate) fn membarrier_query() -> io::Result<u32> {
    syscall(SYS_MEMBARRIER, [0; 6]).map(|m| m as u32)
}

#[repr(C)]
struct IoVec {
    base: usize,
    len: usize,
}

/// The kernel's `struct user_msghdr` (x86-64).
#[repr(C)]
struct MsgHdr {
    name: usize,
    namelen: u32,
    iov: usize,
    iovlen: usize,
    control: usize,
    controllen: usize,
    flags: u32,
}

#[repr(C)]
struct MMsgHdr {
    hdr: MsgHdr,
    len: u32,
}

fn mmsg(iov: &IoVec) -> MMsgHdr {
    MMsgHdr {
        hdr: MsgHdr {
            name: 0,
            namelen: 0,
            iov: iov as *const IoVec as usize,
            iovlen: 1,
            control: 0,
            controllen: 0,
            flags: 0,
        },
        len: 0,
    }
}

/// `sendmmsg(fd, msgs, n, MSG_DONTWAIT)` of one datagram per slice: how
/// many were sent.
pub(crate) fn sendmmsg(fd: BorrowedFd<'_>, msgs: &[&[u8]]) -> io::Result<usize> {
    let iovs: Vec<IoVec> = msgs.iter().map(|m| IoVec { base: m.as_ptr() as usize, len: m.len() }).collect();
    let mut hdrs: Vec<MMsgHdr> = iovs.iter().map(mmsg).collect();
    // The kernel reads `hdrs` (n entries of 64 bytes), each one's iovec in
    // `iovs` and the bytes of `msgs` it points to, and writes each entry's
    // `len`. All three are alive and unborrowed until the call returns.
    syscall(SYS_SENDMMSG, [fd.as_raw_fd() as usize, hdrs.as_mut_ptr() as usize, hdrs.len(), 0x40, 0, 0])
}

/// `recvmmsg(fd, msgs, n, MSG_DONTWAIT, NULL)` into one buffer each: the
/// length of every datagram received.
pub(crate) fn recvmmsg(fd: BorrowedFd<'_>, bufs: &mut [Vec<u8>]) -> io::Result<Vec<usize>> {
    let iovs: Vec<IoVec> = bufs.iter_mut().map(|b| IoVec { base: b.as_mut_ptr() as usize, len: b.len() }).collect();
    let mut hdrs: Vec<MMsgHdr> = iovs.iter().map(mmsg).collect();
    // The kernel reads `hdrs` and `iovs` and writes at most each iovec's
    // `len` bytes into the buffer of `bufs` it points to (their whole
    // initialised length) and each entry's `len`; nothing else touches
    // `bufs`, `iovs` or `hdrs` until the call returns.
    let n = syscall(SYS_RECVMMSG, [fd.as_raw_fd() as usize, hdrs.as_mut_ptr() as usize, hdrs.len(), 0x40, 0, 0])?;
    Ok(hdrs.iter().take(n).map(|h| h.len as usize).collect())
}

/// `waitid(P_PID, pid, &info, options, NULL)`: the `siginfo_t`'s
/// `si_code`, `si_pid` and `si_status` (all 0 when `WNOHANG` found nothing).
pub(crate) fn waitid_pid(pid: u32, options: usize) -> io::Result<(i32, u32, i32)> {
    let mut info = [0u8; 128];
    // The kernel writes at most the 128-byte `siginfo_t` into `info`, a
    // local alive and unborrowed for the call.
    syscall(SYS_WAITID, [1, pid as usize, info.as_mut_ptr() as usize, options, 0, 0])?;
    let word = |at: usize| i32::from_ne_bytes([info[at], info[at + 1], info[at + 2], info[at + 3]]);
    Ok((word(8), word(16) as u32, word(24)))
}

/// `landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION)`: the
/// ABI version.
pub(crate) fn landlock_abi() -> io::Result<u32> {
    syscall(SYS_LANDLOCK_CREATE_RULESET, [0, 0, 1, 0, 0, 0]).map(|v| v as u32)
}

/// `landlock_create_ruleset` handling the `handled` rights
/// (`LANDLOCK_ACCESS_FS_*` bits): a new ruleset descriptor.
pub(crate) fn landlock_ruleset(handled: u64) -> io::Result<OwnedFd> {
    let attr = handled.to_ne_bytes();
    // The kernel reads the 8-byte `struct landlock_ruleset_attr` (ABI 1-3:
    // `handled_access_fs`) from `attr`, a local alive for the call.
    let ruleset = syscall(SYS_LANDLOCK_CREATE_RULESET, [attr.as_ptr() as usize, 8, 0, 0, 0, 0])?;
    // SAFETY: on success landlock_create_ruleset returns a new descriptor
    // that nothing else in this process knows of: the OwnedFd owns it and
    // closes it once.
    #[allow(unsafe_code)]
    let ruleset = unsafe { OwnedFd::from_raw_fd(ruleset as RawFd) };
    Ok(ruleset)
}

/// `landlock_add_rule(ruleset, LANDLOCK_RULE_PATH_BENEATH, {access, beneath}, 0)`.
pub(crate) fn landlock_add_beneath(ruleset: BorrowedFd<'_>, beneath: BorrowedFd<'_>, access: u64) -> io::Result<()> {
    // `struct landlock_path_beneath_attr` is packed: u64 rights, s32 fd.
    let mut attr = [0u8; 12];
    attr[..8].copy_from_slice(&access.to_ne_bytes());
    attr[8..].copy_from_slice(&beneath.as_raw_fd().to_ne_bytes());
    // The kernel reads the 12 bytes of `attr`, a local alive for the call.
    syscall(SYS_LANDLOCK_ADD_RULE, [ruleset.as_raw_fd() as usize, 1, attr.as_ptr() as usize, 0, 0, 0]).map(|_| ())
}

/// `landlock_restrict_self(ruleset, 0)`: for good.
pub(crate) fn landlock_restrict_self(ruleset: BorrowedFd<'_>) -> io::Result<()> {
    syscall(SYS_LANDLOCK_RESTRICT_SELF, [ruleset.as_raw_fd() as usize, 0, 0, 0, 0, 0]).map(|_| ())
}

/// Restrict this process for good (Landlock ABI 1): the `access` rights
/// (`LANDLOCK_ACCESS_FS_*` bits, all handled) beneath `dir` and nowhere
/// else. Sets `no_new_privs` first, as Linux requires.
pub(crate) fn landlock_beneath(dir: BorrowedFd<'_>, access: u64) -> io::Result<()> {
    let ruleset = landlock_ruleset(access)?;
    landlock_add_beneath(ruleset.as_fd(), dir, access)?;
    prctl(38, 1, 0, 0, 0)?; // PR_SET_NO_NEW_PRIVS
    landlock_restrict_self(ruleset.as_fd())
}

/// `prctl` with integer arguments only.
pub(crate) fn prctl(option: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> io::Result<usize> {
    syscall(SYS_PRCTL, [option, a2, a3, a4, a5, 0])
}

/// `struct flock` (x86-64).
#[repr(C)]
#[derive(Clone, Copy)]
struct Flock {
    l_type: i16,
    l_whence: i16,
    l_start: i64,
    l_len: i64,
    l_pid: i32,
}

/// `fcntl(fd, F_GETLK, {l_type, SEEK_SET, start, len, 0})`: the `l_type`
/// and `l_pid` the kernel leaves in the structure.
pub(crate) fn getlk(fd: BorrowedFd<'_>, l_type: i16, start: i64, len: i64) -> io::Result<(i16, i32)> {
    let mut f = Flock { l_type, l_whence: 0, l_start: start, l_len: len, l_pid: 0 };
    // The kernel reads and writes the 32-byte `f`, a local alive and
    // unborrowed for the call.
    syscall(SYS_FCNTL, [fd.as_raw_fd() as usize, 5, &mut f as *mut Flock as usize, 0, 0, 0])?;
    Ok((f.l_type, f.l_pid))
}

/// `fcntl(fd, F_SETLK, {l_type, SEEK_SET, start, len, 0})`.
pub(crate) fn setlk(fd: BorrowedFd<'_>, l_type: i16, start: i64, len: i64) -> io::Result<()> {
    let f = Flock { l_type, l_whence: 0, l_start: start, l_len: len, l_pid: 0 };
    // The kernel reads the 32-byte `f`, a local alive for the call.
    syscall(SYS_FCNTL, [fd.as_raw_fd() as usize, 6, &f as *const Flock as usize, 0, 0, 0]).map(|_| ())
}

/// `pwritev2(fd, {buf}, 1, offset, 0)`: the bytes written.
pub(crate) fn pwritev2(fd: BorrowedFd<'_>, buf: &[u8], offset: u64) -> io::Result<usize> {
    let iov = IoVec { base: buf.as_ptr() as usize, len: buf.len() };
    // The kernel reads one iovec from `iov` and `buf.len()` bytes of `buf`,
    // both alive for the call. x86-64 passes the offset as one register
    // (pos_l) and its high half (pos_h) as zero.
    syscall(SYS_PWRITEV2, [fd.as_raw_fd() as usize, &iov as *const IoVec as usize, 1, offset as usize, 0, 0])
}

/// Signals that arrived since start, bit `n` for signal `n`.
static CAUGHT: AtomicU64 = AtomicU64::new(0);

/// The handler: async-signal-safe (one atomic OR).
extern "C" fn on_signal(sig: i32) {
    if (1..64).contains(&sig) {
        CAUGHT.fetch_or(1 << sig, Ordering::SeqCst);
    }
}

// SAFETY: `signal` is the C library's (musl's on the guest, glibc's in host
// tests), with this exact C signature: `void (*signal(int, void (*)(int)))(int)`.
#[allow(unsafe_code)]
unsafe extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

/// Install [`on_signal`] for `sig`. Callers pass only asynchronous signals
/// (never a fault signal, whose handler must not return).
pub(crate) fn catch(sig: i32) -> io::Result<()> {
    // SAFETY: `on_signal` is a valid `extern "C" fn(i32)` that only does an
    // atomic OR, so it is safe to run at any instruction of any thread; the
    // callers (the SDK's `probe::Signal`) pass only USR1, USR2, CHLD, WINCH
    // and ALRM, so no fault or stack-overflow handler is replaced.
    #[allow(unsafe_code)]
    let old = unsafe { signal(sig, on_signal) };
    if old == usize::MAX { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Whether `sig` arrived since it was caught.
pub(crate) fn caught(sig: i32) -> bool {
    CAUGHT.load(Ordering::SeqCst) & (1 << sig) != 0
}

/// `kill(getpid(), sig)`.
pub(crate) fn raise(sig: i32) -> io::Result<()> {
    let pid = syscall(SYS_GETPID, [0; 6])?;
    syscall(SYS_KILL, [pid, sig as usize, 0, 0, 0, 0]).map(|_| ())
}

/// `gettid()`.
pub(crate) fn gettid() -> io::Result<i32> {
    syscall(SYS_GETTID, [0; 6]).map(|t| t as i32)
}

/// `tkill(tid, sig)`: a signal for one thread (musl's `raise`).
pub(crate) fn tkill(tid: i32, sig: i32) -> io::Result<()> {
    syscall(SYS_TKILL, [tid as usize, sig as usize, 0, 0, 0, 0]).map(|_| ())
}

/// `rt_sigprocmask(how, &set, &old, 8)`: the previous mask.
fn sigprocmask(how: usize, set: u64) -> io::Result<u64> {
    let mut old = 0u64;
    // The kernel reads 8 bytes of `set` and writes 8 bytes of `old`, both
    // locals alive for the call.
    syscall(SYS_RT_SIGPROCMASK, [how, &set as *const u64 as usize, &mut old as *mut u64 as usize, 8, 0, 0])?;
    Ok(old)
}

/// Block `sig`, send it to this thread (it stays pending: no other thread
/// may take it), then `rt_sigsuspend` with a
/// mask that lets it in. `Ok(true)`: the call returned `EINTR` with the
/// handler run. The previous mask is put back.
pub(crate) fn suspend_for(sig: i32) -> io::Result<bool> {
    let bit = 1u64 << (sig - 1);
    let old = sigprocmask(0, bit)?; // SIG_BLOCK
    let result = gettid().and_then(|tid| tkill(tid, sig)).and_then(|()| {
        let wait = old & !bit;
        // The kernel reads 8 bytes of `wait`, a local alive for the call.
        match syscall(SYS_RT_SIGSUSPEND, [&wait as *const u64 as usize, 8, 0, 0, 0, 0]) {
            Err(e) if e.raw_os_error() == Some(4) => Ok(true), // EINTR
            Err(e) => Err(e),
            Ok(_) => Ok(false),
        }
    });
    sigprocmask(2, old)?; // SIG_SETMASK
    result.map(|eintr| eintr && caught(sig))
}
