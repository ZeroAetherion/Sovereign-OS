//! Child processes: exit statuses and reaping.
//!
//! On Popcorn, orphans are reaped by the kernel (nobody re-parents them to
//! PID 1), so a supervisor only ever sees its own children.

use std::fmt;
use std::io;
use std::os::unix::process::ExitStatusExt;

use rustix::process::{WaitOptions, WaitStatus};

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// `exit(code)`.
    Code(i32),
    /// Killed by a signal.
    Signal(i32),
}

impl Exit {
    /// Shell-style status: the code, or `128 + signal`.
    pub const fn status(self) -> i32 {
        match self {
            Self::Code(c) => c,
            Self::Signal(s) => 128 + s,
        }
    }

    /// Whether it exited with code 0.
    pub const fn success(self) -> bool {
        matches!(self, Self::Code(0))
    }

    fn from_wait(st: WaitStatus) -> Self {
        match (st.exit_status(), st.terminating_signal()) {
            (Some(c), _) => Self::Code(c),
            (None, Some(s)) => Self::Signal(s),
            // Stopped/continued are not reported without WUNTRACED/WCONTINUED.
            (None, None) => Self::Code(-1),
        }
    }
}

impl From<std::process::ExitStatus> for Exit {
    fn from(st: std::process::ExitStatus) -> Self {
        match (st.code(), st.signal()) {
            (Some(c), _) => Self::Code(c),
            (None, Some(s)) => Self::Signal(s),
            (None, None) => Self::Code(-1),
        }
    }
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(c) => write!(f, "exit code {c}"),
            Self::Signal(s) => {
                write!(f, "killed by signal {s}{}", signal_name(*s).map(|n| format!(" ({n})")).unwrap_or_default())
            }
        }
    }
}

/// Short name of common signals.
pub const fn signal_name(sig: i32) -> Option<&'static str> {
    Some(match sig {
        1 => "SIGHUP",
        2 => "SIGINT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        31 => "SIGSYS",
        _ => return None,
    })
}

/// Wait for any child to end (`wait4(-1, ..)`); `Ok(None)` if there are no
/// children left (`ECHILD`).
pub fn reap_any() -> crate::Result<Option<(u32, Exit)>> {
    match rustix::process::wait(WaitOptions::empty()) {
        Ok(Some((pid, st))) => Ok(Some((pid.as_raw_nonzero().get().unsigned_abs(), Exit::from_wait(st)))),
        Ok(None) | Err(rustix::io::Errno::CHILD) => Ok(None),
        Err(e) => Err(io::Error::from(e)),
    }
}

/// Outcome of [`try_reap_any`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reap {
    /// Child `pid` ended.
    Ended(u32, Exit),
    /// Children exist but none has ended yet.
    Running,
    /// No children left.
    NoChildren,
}

/// Like [`reap_any`] without blocking (`WNOHANG`).
pub fn try_reap_any() -> crate::Result<Reap> {
    match rustix::process::wait(WaitOptions::NOHANG) {
        Ok(Some((pid, st))) => Ok(Reap::Ended(pid.as_raw_nonzero().get().unsigned_abs(), Exit::from_wait(st))),
        Ok(None) => Ok(Reap::Running),
        Err(rustix::io::Errno::CHILD) => Ok(Reap::NoChildren),
        Err(e) => Err(io::Error::from(e)),
    }
}

/// Send `SIGTERM` to process `pid` (Popcorn applies the default action: it
/// ends the process).
pub fn terminate(pid: u32) -> crate::Result<()> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let pid = rustix::process::Pid::from_raw(raw).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).map_err(io::Error::from)
}

/// Send `SIGINT` to process `pid` (what `^C` does).
pub fn interrupt(pid: u32) -> crate::Result<()> {
    let raw = i32::try_from(pid).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let pid = rustix::process::Pid::from_raw(raw).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    rustix::process::kill_process(pid, rustix::process::Signal::INT).map_err(io::Error::from)
}

/// This process's id.
pub fn id() -> u32 {
    std::process::id()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses() {
        assert_eq!(Exit::Code(3).status(), 3);
        assert_eq!(Exit::Signal(2).status(), 130);
        assert!(Exit::Code(0).success());
        assert!(!Exit::Signal(9).success());
        assert_eq!(Exit::Signal(2).to_string(), "killed by signal 2 (SIGINT)");
        assert_eq!(Exit::Code(7).to_string(), "exit code 7");
    }

    #[test]
    fn std_status_conversion() {
        let st = std::process::ExitStatus::from_raw(5 << 8);
        assert_eq!(Exit::from(st), Exit::Code(5));
        let st = std::process::ExitStatus::from_raw(9);
        assert_eq!(Exit::from(st), Exit::Signal(9));
    }
}
