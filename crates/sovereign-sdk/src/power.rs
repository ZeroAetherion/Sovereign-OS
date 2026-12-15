// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Power off / restart, and how a console program asks PID 1 for them.
//!
//! On Aetherion, `reboot(2)` needs the process's `Object::Power` capability
//! (granted to processes that may write the volume); the kernel commits the
//! AetherionFS volume first, then restarts or powers off via ACPI `\_S5_`.
//!
//! Protocol: a supervised console program (the shell) exits with
//! [`PowerAction::exit_code`]; `dominion-init` maps it back with
//! [`PowerAction::from_exit_code`], stops the other services and calls
//! [`execute`]. Init owns shutdown so it happens once, in order.

use std::fmt;
use std::io;

use rustix::system::RebootCommand;

/// Exit code meaning "power off the machine".
pub const EXIT_POWEROFF: i32 = 200;
/// Exit code meaning "restart the machine".
pub const EXIT_REBOOT: i32 = 201;

/// A machine power transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    /// Soft off (ACPI S5).
    PowerOff,
    /// Restart.
    Reboot,
}

impl PowerAction {
    /// The exit code a supervised program uses to request this action.
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::PowerOff => EXIT_POWEROFF,
            Self::Reboot => EXIT_REBOOT,
        }
    }

    /// The action a supervised program's exit code requests, if any.
    pub const fn from_exit_code(code: i32) -> Option<Self> {
        match code {
            EXIT_POWEROFF => Some(Self::PowerOff),
            EXIT_REBOOT => Some(Self::Reboot),
            _ => None,
        }
    }
}

impl fmt::Display for PowerAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PowerOff => "power off",
            Self::Reboot => "restart",
        })
    }
}

/// Flush every filesystem (`sync(2)`).
pub fn sync() {
    rustix::fs::sync();
}

/// Sync, then power off or restart. Returns only on failure (for example
/// `EPERM` without the power capability).
pub fn execute(action: PowerAction) -> io::Error {
    sync();
    let cmd = match action {
        PowerAction::PowerOff => RebootCommand::PowerOff,
        PowerAction::Reboot => RebootCommand::Restart,
    };
    match rustix::system::reboot(cmd) {
        Ok(()) => io::Error::other("reboot(2) returned without a power transition"),
        Err(e) => e.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_round_trip() {
        for a in [PowerAction::PowerOff, PowerAction::Reboot] {
            assert_eq!(PowerAction::from_exit_code(a.exit_code()), Some(a));
        }
        for code in [0, 1, 2, 127, 130, 199, 202, 255, -1] {
            assert_eq!(PowerAction::from_exit_code(code), None);
        }
    }
}
