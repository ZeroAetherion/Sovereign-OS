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
//! Works on the console and on pty slaves alike (Aetherion's `TCGETS` and
//! `TCSETS`; rustix tries `TCGETS2` first and falls back on `ENOTTY`).

use std::io;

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
    fn raw_drops_canonical_echo_signals_and_translation_only() {
        let local = LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG | LocalModes::IEXTEN | LocalModes::ECHOCTL;
        let input = InputModes::ICRNL | InputModes::IXON | InputModes::IUTF8;
        assert_eq!(raw_flags(local, input), (LocalModes::ECHOCTL, InputModes::IUTF8));
    }
}
