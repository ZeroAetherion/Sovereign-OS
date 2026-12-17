// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Terminal modes for a program that reads keys itself, such as a shell's
//! line editor.
//!
//! [`Raw::enter`] switches stdin's terminal out of canonical mode: no echo,
//! no line editing by the kernel, no `^C`/`^\` signals (`ISIG` off, so `^C`
//! arrives as byte 3), `CR` not turned into `LF`, one byte at a time
//! (`VMIN` 1, `VTIME` 0). Output processing (`OPOST`/`ONLCR`) is left as it
//! was, so `\n` still starts a new line. Dropping the guard, or
//! [`Raw::restore`], puts back the modes it found; a shell restores them
//! before it runs a command, so the command gets the usual cooked terminal.
//!
//! [`NoEcho::enter`] keeps canonical input (the kernel edits the line:
//! Backspace, `^U`) but stops echoing it, for a secret typed on the console
//! such as the `/data` passphrase; [`wait_readable`] waits for input with a
//! time limit without reading it.
//!
//! Works on the console and on pty slaves alike (Aetherion's `TCGETS` and
//! `TCSETS`; rustix tries `TCGETS2` first and falls back on `ENOTTY`).

use std::io;
use std::time::Duration;

use rustix::termios::{self, InputModes, LocalModes, OptionalActions, SpecialCodeIndex, Termios};

/// Whether stdin is a terminal.
pub fn stdin_is_terminal() -> bool {
    termios::isatty(io::stdin())
}

/// Raw input on stdin's terminal until dropped.
#[derive(Debug)]
#[must_use = "the terminal goes back to its saved modes when this is dropped"]
pub struct Raw {
    saved: Termios,
}

impl Raw {
    /// Leave canonical mode on stdin (see the module documentation).
    /// Fails with `ENOTTY` if stdin is not a terminal.
    pub fn enter() -> crate::Result<Raw> {
        let saved = termios::tcgetattr(io::stdin())?;
        termios::tcsetattr(io::stdin(), OptionalActions::Now, &raw_modes(&saved))?;
        Ok(Raw { saved })
    }

    /// Put back the modes saved by [`Raw::enter`] (also done on drop).
    pub fn restore(&self) -> crate::Result<()> {
        termios::tcsetattr(io::stdin(), OptionalActions::Now, &self.saved).map_err(io::Error::from)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Canonical input on stdin's terminal with echo off, until dropped.
#[derive(Debug)]
#[must_use = "the terminal goes back to its saved modes when this is dropped"]
pub struct NoEcho {
    saved: Termios,
}

impl NoEcho {
    /// Stop echoing what is typed on stdin (lines are still edited by the
    /// kernel). Fails with `ENOTTY` if stdin is not a terminal.
    pub fn enter() -> crate::Result<NoEcho> {
        let saved = termios::tcgetattr(io::stdin())?;
        let mut t = saved.clone();
        t.local_modes = no_echo(t.local_modes);
        termios::tcsetattr(io::stdin(), OptionalActions::Now, &t)?;
        Ok(NoEcho { saved })
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), OptionalActions::Now, &self.saved);
    }
}

/// The local flags of a no-echo line: canonical input kept, every echo off.
fn no_echo(local: LocalModes) -> LocalModes {
    (local | LocalModes::ICANON) - (LocalModes::ECHO | LocalModes::ECHOE | LocalModes::ECHOK | LocalModes::ECHONL)
}

/// Whether stdin has something to read within `timeout` (on a terminal in
/// canonical mode: a whole line, or end of file). Reads nothing.
pub fn wait_readable(timeout: Duration) -> crate::Result<bool> {
    let ts = rustix::event::Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    let stdin = io::stdin();
    let mut fds = [rustix::event::PollFd::new(&stdin, rustix::event::PollFlags::IN)];
    match rustix::event::poll(&mut fds, Some(&ts)) {
        Ok(n) => Ok(n > 0),
        Err(rustix::io::Errno::INTR) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// `t` with canonical input, echo, signals and input translation off.
fn raw_modes(t: &Termios) -> Termios {
    let mut r = t.clone();
    (r.local_modes, r.input_modes) = raw_flags(t.local_modes, t.input_modes);
    r.special_codes[SpecialCodeIndex::VMIN] = 1;
    r.special_codes[SpecialCodeIndex::VTIME] = 0;
    r
}

/// The local and input flags of raw input; every other flag is kept.
fn raw_flags(local: LocalModes, input: InputModes) -> (LocalModes, InputModes) {
    (
        local - (LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN),
        input - (InputModes::ICRNL | InputModes::INLCR | InputModes::IGNCR | InputModes::IXON),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_echo_keeps_the_line_discipline() {
        let local = LocalModes::ICANON | LocalModes::ECHO | LocalModes::ECHOE | LocalModes::ISIG;
        assert_eq!(no_echo(local), LocalModes::ICANON | LocalModes::ISIG);
        assert!(no_echo(LocalModes::empty()).contains(LocalModes::ICANON));
    }

    #[test]
    fn raw_drops_canonical_echo_signals_and_translation_only() {
        let local = LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN | LocalModes::ECHOCTL;
        let input = InputModes::ICRNL | InputModes::IXON | InputModes::IUTF8;
        assert_eq!(raw_flags(local, input), (LocalModes::ECHOCTL, InputModes::IUTF8));
    }
}
