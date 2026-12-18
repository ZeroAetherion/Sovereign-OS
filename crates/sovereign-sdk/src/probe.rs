// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Kernel conformance probes: the Linux calls foreign programs make that
//! Sovereign's own programs do not, each issued exactly as such a program
//! issues it and answered as the kernel answers it (no fallback). They
//! back `compat-probe` (`virtue-compat`), which reports each one as `ok` or
//! as a gap named by its upstream issue. Nothing here works around a
//! missing call: a refusal is returned as the kernel's error.
//!
//! * memory: [`mincore_touched`], and the answers for page 0, which is
//!   never mapped ([`mincore_page_zero`], [`madvise_page_zero`],
//!   [`msync_page_zero`]);
//! * processes: [`waitid_stopped_now`], [`waitid_exited`];
//! * descriptors and events: [`close_range_one`], [`epoll_pwait2_now`],
//!   [`readable_within`], [`membarrier_query`], [`sendmmsg`],
//!   [`recvmmsg`], [`pwritev2`];
//! * record locks: [`get_lock`], [`set_lock`];
//! * W^X and confinement: [`mdwe`], [`set_mdwe`], [`landlock_abi`],
//!   [`landlock_beneath`];
//! * asynchronous signals: [`Signal`] ([`Signal::catch`],
//!   [`Signal::caught`], [`Signal::raise`], [`Signal::suspend`],
//!   [`read_restarted`]).

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::event::epoll;

use crate::sys::probe as sys;

/// The residency byte `mincore` gives for a page of this process's heap
/// that was just written (bit 0: resident).
pub fn mincore_touched() -> crate::Result<u8> {
    sys::mincore_touched()
}

/// `mincore` of page 0, which no process maps (Linux: `ENOMEM`).
pub fn mincore_page_zero() -> crate::Result<()> {
    sys::mincore_page_zero()
}

/// `madvise(MADV_NORMAL)` of page 0 (Linux: `ENOMEM`).
pub fn madvise_page_zero() -> crate::Result<()> {
    sys::madvise_page_zero()
}

/// `msync(MS_ASYNC)` of page 0 (Linux: `ENOMEM`).
pub fn msync_page_zero() -> crate::Result<()> {
    sys::msync_page_zero()
}

/// `waitid(P_PID, pid, WSTOPPED | WNOHANG)`, as job-control shells poll a
/// job (brush after every command): `Some(pid)` when the child stopped,
/// `None` when there is nothing to report (Linux: `si_pid` 0).
pub fn waitid_stopped_now(pid: u32) -> crate::Result<Option<u32>> {
    sys::waitid_pid(pid, 2 | 1).map(|(_, p, _)| (p != 0).then_some(p))
}

/// `waitid(P_PID, pid, WEXITED)`: waits for the child to end and reaps it:
/// `(si_code, si_status)` (`CLD_EXITED` = 1 with the exit code).
pub fn waitid_exited(pid: u32) -> crate::Result<(i32, i32)> {
    sys::waitid_pid(pid, 4).map(|(code, _, status)| (code, status))
}

/// `close_range(fd, fd, 0)`: whether the descriptor is closed afterwards.
pub fn close_range_one(fd: OwnedFd) -> crate::Result<bool> {
    sys::close_range_one(fd)
}

/// A new epoll instance with nothing in it, and `epoll_pwait2` on it with
/// a zero timeout: the number of events (Linux: 0).
pub fn epoll_pwait2_now() -> crate::Result<usize> {
    let ep = epoll::create(epoll::CreateFlags::CLOEXEC)?;
    sys::epoll_pwait2_now(ep.as_fd())
}

/// Whether `fd` becomes readable within `timeout`, asked of a new epoll
/// instance (`epoll_wait`).
pub fn readable_within(fd: BorrowedFd<'_>, timeout: Duration) -> crate::Result<bool> {
    let ep = epoll::create(epoll::CreateFlags::CLOEXEC)?;
    epoll::add(&ep, fd, epoll::EventData::new_u64(1), epoll::EventFlags::IN)?;
    let mut events = Vec::with_capacity(1);
    let t = rustix::event::Timespec { tv_sec: timeout.as_secs() as i64, tv_nsec: timeout.subsec_nanos() as i64 };
    epoll::wait(&ep, rustix::buffer::spare_capacity(&mut events), Some(&t))?;
    Ok(!events.is_empty())
}

/// `membarrier(MEMBARRIER_CMD_QUERY)`: the commands the kernel supports.
pub fn membarrier_query() -> crate::Result<u32> {
    sys::membarrier_query()
}

/// `sendmmsg` of one datagram per slice (non-blocking): how many went.
pub fn sendmmsg(fd: BorrowedFd<'_>, msgs: &[&[u8]]) -> crate::Result<usize> {
    sys::sendmmsg(fd, msgs)
}

/// `recvmmsg` into one buffer each (non-blocking): each datagram's length.
pub fn recvmmsg(fd: BorrowedFd<'_>, bufs: &mut [Vec<u8>]) -> crate::Result<Vec<usize>> {
    sys::recvmmsg(fd, bufs)
}

/// `pwritev2` of `buf` at `offset` with no flags: the bytes written.
pub fn pwritev2(fd: BorrowedFd<'_>, buf: &[u8], offset: u64) -> crate::Result<usize> {
    sys::pwritev2(fd, buf, offset)
}

/// A POSIX record lock's type (`struct flock`'s `l_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockType {
    /// `F_RDLCK`.
    Read,
    /// `F_WRLCK`.
    Write,
    /// `F_UNLCK`.
    Unlocked,
    /// Anything else the kernel left there.
    Other(i16),
}

impl LockType {
    const fn raw(self) -> i16 {
        match self {
            Self::Read => 0,
            Self::Write => 1,
            Self::Unlocked => 2,
            Self::Other(t) => t,
        }
    }

    const fn from_raw(t: i16) -> Self {
        match t {
            0 => Self::Read,
            1 => Self::Write,
            2 => Self::Unlocked,
            t => Self::Other(t),
        }
    }
}

/// `F_GETLK` for a lock of type `kind` on `len` bytes at `start`: the type
/// the kernel writes back ([`LockType::Unlocked`] when nothing conflicts)
/// and the pid it names.
pub fn get_lock(fd: BorrowedFd<'_>, kind: LockType, start: i64, len: i64) -> crate::Result<(LockType, i32)> {
    let (t, pid) = sys::getlk(fd, kind.raw(), start, len)?;
    Ok((LockType::from_raw(t), pid))
}

/// `F_SETLK` (never waits; Linux answers `EAGAIN` on a conflict).
pub fn set_lock(fd: BorrowedFd<'_>, kind: LockType, start: i64, len: i64) -> crate::Result<()> {
    sys::setlk(fd, kind.raw(), start, len)
}

/// `PR_MDWE_REFUSE_EXEC_GAIN`.
pub const MDWE_REFUSE_EXEC_GAIN: u32 = 1;
/// `PR_MDWE_NO_INHERIT`.
pub const MDWE_NO_INHERIT: u32 = 2;

/// `prctl(PR_GET_MDWE)`: the memory-deny-write-execute flags.
pub fn mdwe() -> crate::Result<u32> {
    sys::prctl(66, 0, 0, 0, 0).map(|f| f as u32)
}

/// `prctl(PR_SET_MDWE, flags)`: for good (Linux never clears them).
pub fn set_mdwe(flags: u32) -> crate::Result<()> {
    sys::prctl(65, flags as usize, 0, 0, 0).map(|_| ())
}

/// The Landlock ABI version the kernel offers.
pub fn landlock_abi() -> crate::Result<u32> {
    sys::landlock_abi()
}

/// `prctl(PR_SET_NO_NEW_PRIVS, 1)`: for good. Linux asks for it (or
/// `CAP_SYS_ADMIN`) before `landlock_restrict_self`, so every Landlock user
/// sets it first.
pub fn set_no_new_privs() -> crate::Result<()> {
    sys::prctl(38, 1, 0, 0, 0).map(|_| ())
}

/// Landlock ABI 1 rights: read and write files, read directories, make
/// regular files.
pub const LANDLOCK_READ_WRITE: u64 = 2 | 4 | 8 | 256;

/// Confine this process and its children for good (Landlock ABI 1, after
/// `no_new_privs`): the `access` rights beneath `dir` only.
pub fn landlock_beneath(dir: BorrowedFd<'_>, access: u64) -> crate::Result<()> {
    sys::landlock_beneath(dir, access)
}

/// The asynchronous signals a probe may catch (never a fault signal).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// `SIGUSR1`.
    Usr1,
    /// `SIGUSR2`.
    Usr2,
    /// `SIGCHLD`.
    Child,
    /// `SIGWINCH`.
    WindowChange,
    /// `SIGALRM`.
    Alarm,
}

impl Signal {
    /// The signal's number.
    pub const fn number(self) -> i32 {
        match self {
            Self::Usr1 => 10,
            Self::Usr2 => 12,
            Self::Child => 17,
            Self::WindowChange => 28,
            Self::Alarm => 14,
        }
    }

    /// Install the SDK's handler (the C library's `signal()`: `SA_RESTART`),
    /// which only records that the signal arrived.
    pub fn catch(self) -> crate::Result<()> {
        sys::catch(self.number())
    }

    /// Whether the signal arrived since [`Signal::catch`].
    pub fn caught(self) -> bool {
        sys::caught(self.number())
    }

    /// `kill(getpid(), sig)`.
    pub fn raise(self) -> crate::Result<()> {
        sys::raise(self.number())
    }

    /// Block the signal, send it to this thread (`tkill`), then wait for
    /// it with `rt_sigsuspend`:
    /// `true` when that returned `EINTR` after the handler ran. Catch it
    /// first.
    pub fn suspend(self) -> crate::Result<bool> {
        sys::suspend_for(self.number())
    }
}

/// What [`read_restarted`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// The handler ran during the `read`, which went on and returned the
    /// byte written after the signal (`SA_RESTART`).
    Resumed,
    /// The `read` answered `EINTR`.
    Interrupted,
    /// The `read` returned the byte but the handler never ran.
    NoSignal,
}

/// Block in `read` on a pipe while another thread sends `sig` (caught,
/// with `SA_RESTART`) to the reading thread (`tkill`) after 200 ms and
/// writes one byte after 400 ms.
pub fn read_restarted(sig: Signal) -> crate::Result<Restart> {
    let (reader, mut writer) = std::io::pipe()?;
    let tid = sys::gettid()?;
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        let raised = sys::tkill(tid, sig.number());
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::io::Write::write_all(&mut writer, b"x");
        raised
    });
    let mut byte = [0u8; 1];
    // rustix's `read` does not retry on EINTR (std's would hide it).
    let got = rustix::io::read(reader.as_fd(), &mut byte);
    let raised = thread.join().map_err(|_| std::io::Error::other("signal thread panicked"))?;
    raised?;
    match got {
        Err(rustix::io::Errno::INTR) => Ok(Restart::Interrupted),
        Err(e) => Err(e.into()),
        Ok(_) if sig.caught() => Ok(Restart::Resumed),
        Ok(_) => Ok(Restart::NoSignal),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    // These run on the host's Linux: each must give Linux's answer.

    #[test]
    fn page_zero_is_unmapped() {
        for r in [mincore_page_zero(), madvise_page_zero(), msync_page_zero()] {
            assert_eq!(r.expect_err("Linux refuses it").raw_os_error(), Some(12)); // ENOMEM
        }
        assert_eq!(mincore_touched().expect("Linux answers it") & 1, 1);
    }

    #[test]
    fn descriptors_and_events() {
        let f = std::fs::File::open("/dev/null").expect("Linux answers it");
        assert!(close_range_one(f.into()).expect("Linux answers it"));
        assert_eq!(epoll_pwait2_now().expect("Linux answers it"), 0);
        let (a, b) = std::os::unix::net::UnixDatagram::pair().expect("Linux answers it");
        assert_eq!(sendmmsg(a.as_fd(), &[b"one", b"three"]).expect("Linux answers it"), 2);
        assert!(readable_within(b.as_fd(), Duration::from_secs(1)).expect("Linux answers it"));
        let mut bufs = vec![vec![0u8; 16], vec![0u8; 16]];
        assert_eq!(recvmmsg(b.as_fd(), &mut bufs).expect("Linux answers it"), vec![3, 5]);
        assert_eq!(&bufs[1][..5], b"three");
        assert!(!readable_within(b.as_fd(), Duration::from_millis(10)).expect("Linux answers it"));
    }

    #[test]
    fn locks_and_positioned_writes() {
        let dir = std::env::temp_dir().join(format!("sdk-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("Linux answers it");
        let path = dir.join("lock");
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
            .expect("Linux answers it");
        assert_eq!(get_lock(f.as_fd(), LockType::Write, 0, 1).expect("Linux answers it").0, LockType::Unlocked);
        set_lock(f.as_fd(), LockType::Write, 0, 1).expect("Linux answers it");
        assert_eq!(pwritev2(f.as_fd(), b"abc", 4).expect("Linux answers it"), 3);
        assert_eq!(std::fs::read(&path).expect("Linux answers it"), b"\0\0\0\0abc");
        std::fs::remove_dir_all(&dir).expect("Linux answers it");
    }

    #[test]
    fn signals_reach_handlers() {
        Signal::Usr2.catch().expect("Linux answers it");
        assert!(Signal::Usr2.suspend().expect("Linux answers it"));
        Signal::Alarm.catch().expect("Linux answers it");
        assert_eq!(read_restarted(Signal::Alarm).expect("Linux answers it"), Restart::Resumed);
    }
}
