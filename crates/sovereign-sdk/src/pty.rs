// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Pseudo-terminals: run a program on a terminal this process drives
//! (`/dev/ptmx` and `/dev/pts/N`, Aetherion v3.1.2 and later).
//!
//! [`spawn`] opens a pair, sizes it and starts the program on the slave as
//! the leader of a new session whose controlling terminal is that slave
//! (`setsid` + `TIOCSCTTY` in the child), so the slave's line discipline
//! sends `^C` to the program's foreground process as the console's does.
//! The caller keeps the master ([`Pty`]): what it writes is typed input,
//! what it reads is the program's output with the echo.
//!
//! **Hang-up.** When the master closes, Aetherion ends the slave side (reads
//! see end of file, writes fail) but sends no `SIGHUP` (Aetherion #7). A
//! program that is not reading its terminal would run on, so whoever closes a [`Pty`]
//! must end its session first: [`Child::terminate`] signals every process
//! in the session (`/proc/*/stat` field 6), waits, kills what is left and
//! reaps the leader. Dropping a [`Child`] that was not reaped does the
//! same.
//!
//! The SDK never hands out the descriptors: [`Pty`] reads, writes and
//! resizes, and is [`Pollable`].

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Pid, Signal};
use rustix::pty::OpenptFlags;

use crate::poll::{Pollable, sealed};
use crate::process::Exit;
use crate::sysinfo;

/// A terminal's size: character cells, and the pixels they cover (0 if
/// unknown).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WinSize {
    /// Columns.
    pub cols: u16,
    /// Rows.
    pub rows: u16,
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
}

impl WinSize {
    const fn raw(self) -> rustix::termios::Winsize {
        rustix::termios::Winsize { ws_row: self.rows, ws_col: self.cols, ws_xpixel: self.width, ws_ypixel: self.height }
    }
}

/// The master side of a pseudo-terminal (non-blocking).
#[derive(Debug)]
pub struct Pty {
    master: OwnedFd,
    path: String,
}

impl Pty {
    /// The slave's path (`/dev/pts/N`).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Read the program's output (and the echo of typed input). `Ok(0)`:
    /// the terminal hung up (every slave descriptor closed: the session
    /// ended). `WouldBlock` when nothing is waiting.
    pub fn read(&self, buf: &mut [u8]) -> crate::Result<usize> {
        loop {
            return match rustix::io::read(&self.master, &mut *buf) {
                Ok(n) => Ok(n),
                Err(Errno::INTR) => continue,
                // Linux and Aetherion report a master whose slaves all closed
                // with EIO.
                Err(Errno::IO) => Ok(0),
                Err(e) => Err(e.into()),
            };
        }
    }

    /// Type `bytes` (they pass through the slave's line discipline). May
    /// take fewer than all (`WouldBlock` when the input queue is full).
    pub fn write(&self, bytes: &[u8]) -> crate::Result<usize> {
        loop {
            return match rustix::io::write(&self.master, bytes) {
                Ok(n) => Ok(n),
                Err(Errno::INTR) => continue,
                Err(e) => Err(e.into()),
            };
        }
    }

    /// Set the terminal's size (`TIOCSWINSZ`; programs read it with
    /// `TIOCGWINSZ`).
    pub fn resize(&self, size: WinSize) -> crate::Result<()> {
        rustix::termios::tcsetwinsize(&self.master, size.raw())?;
        Ok(())
    }
}

impl sealed::Source for Pty {
    fn source_fd(&self) -> BorrowedFd<'_> {
        self.master.as_fd()
    }
}

impl Pollable for Pty {}

/// What [`Child::terminate`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// How the session leader ended.
    pub exit: Exit,
    /// Signals sent to processes of the session (0: it had already ended).
    pub signalled: usize,
}

/// A program started on a pseudo-terminal: the leader of its own session.
#[derive(Debug)]
pub struct Child {
    inner: std::process::Child,
    pid: u32,
    exit: Option<Exit>,
}

impl Child {
    /// Process id (also its session id).
    pub const fn id(&self) -> u32 {
        self.pid
    }

    /// Whether it has ended, reaping it if so (without blocking).
    pub fn try_wait(&mut self) -> crate::Result<Option<Exit>> {
        if self.exit.is_none() {
            self.exit = self.inner.try_wait()?.map(Exit::from);
        }
        Ok(self.exit)
    }

    /// End the whole session: `SIGTERM` to every process in it, up to
    /// `grace` for them to go, then `SIGKILL` to whatever is left; reaps
    /// the leader. A session that already ended (`ESRCH` everywhere) is not
    /// an error.
    pub fn terminate(&mut self, grace: Duration) -> crate::Result<Ended> {
        if let Some(exit) = self.try_wait()?
            && !session_alive(self.pid)
        {
            return Ok(Ended { exit, signalled: 0 });
        }
        let mut signalled = signal_session(self.pid, Signal::TERM);
        let deadline = Instant::now() + grace;
        loop {
            self.try_wait()?;
            if self.exit.is_some() && !session_alive(self.pid) {
                break;
            }
            if Instant::now() >= deadline {
                signalled += signal_session(self.pid, Signal::KILL);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let exit = match self.exit {
            Some(e) => e,
            None => Exit::from(self.inner.wait()?),
        };
        self.exit = Some(exit);
        Ok(Ended { exit, signalled })
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.exit.is_none() {
            let _ = self.terminate(Duration::from_millis(500));
        }
    }
}

/// Processes of session `sid` that have not ended, other than this one.
fn session_members(sid: u32) -> Vec<u32> {
    let me = std::process::id();
    sysinfo::processes()
        .into_iter()
        .filter(|p| p.session == sid && p.pid != me && !p.is_zombie())
        .map(|p| p.pid)
        .collect()
}

fn session_alive(sid: u32) -> bool {
    !session_members(sid).is_empty()
}

fn pid(raw: u32) -> Option<Pid> {
    Pid::from_raw(i32::try_from(raw).ok()?)
}

/// Send `sig` to session `sid`'s processes; returns how many took it.
fn signal_session(sid: u32, sig: Signal) -> usize {
    let mut sent = 0;
    // The leader's process group first (the leader and the jobs it did not
    // move to other groups). ESRCH: the group has already exited. Aetherion
    // before v3.2.1 refused group signals (EPERM); the sweep below covers
    // that too.
    if let Some(leader) = pid(sid) {
        match rustix::process::kill_process_group(leader, sig) {
            Ok(()) => sent += 1,
            // Already exited.
            Err(Errno::SRCH) => {}
            // EPERM before Aetherion v3.2.1: left to the sweep.
            Err(_) => {}
        }
    }
    // Then every member of the session, in whatever group (a job the
    // shell started in its own group). An error is ESRCH: it
    // exited since the listing, which is what we want anyway.
    for member in session_members(sid) {
        let Some(p) = pid(member) else { continue };
        if rustix::process::kill_process(p, sig).is_ok() {
            sent += 1;
        }
    }
    sent
}

/// Start `program` with `args` (and the environment plus `env`) on a new
/// pseudo-terminal of `size`, as the leader of a new session controlled by
/// it.
///
/// The pair is set up here, in the parent: open `/dev/ptmx`, unlock it,
/// look up and open `/dev/pts/N`, set the size. std builds the C strings
/// for the program, `args` and the environment before it forks; the child
/// only `dup2`s the slave onto 0, 1 and 2, calls `setsid` and
/// `TIOCSCTTY` and execs. This process keeps no descriptor of the slave,
/// so the master sees the hang-up once the session's last one closes.
pub fn spawn(program: &str, args: &[&str], env: &[(&str, &str)], size: WinSize) -> crate::Result<(Pty, Child)> {
    let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;
    let name = rustix::pty::ptsname(&master, Vec::new())?;
    let path = name.to_string_lossy().into_owned();
    let slave = rustix::fs::open(name.as_c_str(), OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC, Mode::empty())?;
    rustix::termios::tcsetwinsize(&master, size.raw())?;
    let flags = rustix::fs::fcntl_getfl(&master)?;
    rustix::fs::fcntl_setfl(&master, flags | OFlags::NONBLOCK)?;

    let mut cmd = Command::new(program);
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::from(slave.try_clone()?));
    cmd.stdout(Stdio::from(slave.try_clone()?));
    cmd.stderr(Stdio::from(slave.try_clone()?));
    crate::sys::pty::new_session_on(&mut cmd, slave);
    let inner = cmd.spawn()?;
    // The command holds this process's copies of the slave: close them.
    drop(cmd);
    let pid = inner.id();
    Ok((Pty { master, path }, Child { inner, pid, exit: None }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    const SIZE: WinSize = WinSize { cols: 80, rows: 24, width: 640, height: 384 };

    /// Everything the pty prints until it hangs up (or `limit` passes).
    fn drain(pty: &Pty, limit: Duration) -> String {
        let mut out = Vec::new();
        let mut buf = [0u8; 1024];
        let end = Instant::now() + limit;
        while Instant::now() < end {
            match pty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("read: {e}"),
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn runs_a_program_on_its_own_controlling_terminal() {
        let script = "stty size; tty; echo via-tty > /dev/tty; echo \"sid-$(ps -o sid= -p $$ | tr -d ' ')\"";
        let (pty, mut child) = spawn("/bin/sh", &["-c", script], &[("SOVEREIGN_TEST", "1")], SIZE).expect("spawn");
        assert!(pty.path().starts_with("/dev/pts/"));
        let out = drain(&pty, Duration::from_secs(10));
        assert!(out.contains("24 80\r\n"), "TIOCSWINSZ before exec: {out:?}");
        assert!(out.contains(pty.path()), "stdin is the slave: {out:?}");
        assert!(out.contains("via-tty"), "/dev/tty is the controlling terminal: {out:?}");
        assert!(out.contains(&format!("sid-{}", child.id())), "the child leads its session: {out:?}");
        let ended = child.terminate(Duration::from_secs(5)).expect("reap");
        assert_eq!(ended.exit, Exit::Code(0));
    }

    #[test]
    fn typed_input_and_resize() {
        let (pty, mut child) =
            spawn("/bin/sh", &["-c", "read x; echo got-$x; read y; stty size"], &[], SIZE).expect("spawn");
        pty.write(b"abc\n").expect("type");
        pty.resize(WinSize { cols: 100, rows: 30, ..SIZE }).expect("resize");
        pty.write(b"\n").expect("type");
        let out = drain(&pty, Duration::from_secs(10));
        assert!(out.contains("abc\r\n"), "echo: {out:?}");
        assert!(out.contains("got-abc\r\n"), "{out:?}");
        assert!(out.contains("30 100\r\n"), "{out:?}");
        assert_eq!(child.terminate(Duration::from_secs(5)).expect("reap").exit, Exit::Code(0));
    }

    #[test]
    fn terminate_ends_the_whole_session() {
        let (pty, mut child) =
            spawn("/bin/sh", &["-c", "sleep 300 & sleep 300 & echo started; wait"], &[], SIZE).expect("spawn");
        let mut seen = String::new();
        let end = Instant::now() + Duration::from_secs(10);
        while !seen.contains("started") && Instant::now() < end {
            seen += &drain(&pty, Duration::from_millis(100));
        }
        assert!(seen.contains("started"), "{seen:?}");
        let sid = child.id();
        assert!(session_members(sid).len() >= 3, "sh and both sleeps");
        let ended = child.terminate(Duration::from_secs(5)).expect("terminate");
        // Linux: one group signal reaches all three; Aetherion: one each.
        assert!(ended.signalled >= 1, "{ended:?}");
        assert!(!ended.exit.success());
        assert!(session_members(sid).is_empty(), "nothing of the session is left");
        // Ending an ended session again is not an error.
        assert_eq!(child.terminate(Duration::from_secs(1)).expect("again").signalled, 0);
        // The session's terminal hung up.
        assert_eq!(pty.read(&mut [0u8; 16]).expect("read"), 0);
    }
}
