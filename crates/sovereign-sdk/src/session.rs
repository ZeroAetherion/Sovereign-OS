// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Session hand-off: how the program `dominion-init` runs on the console
//! (the desktop compositor or the console shell) asks it for what comes
//! next, through its exit code.
//!
//! | code | meaning                                              |
//! |------|------------------------------------------------------|
//! | 200  | power off ([`PowerAction::PowerOff`])                |
//! | 201  | restart ([`PowerAction::Reboot`])                    |
//! | 202  | switch to the console session (`sovereign-sh`)       |
//! | 203  | switch to the desktop session (`sovereign-compositor`) |
//!
//! Any other exit restarts the same session (with back-off). Init runs one
//! session at a time: the desktop and the console shell never share the
//! keyboard.

use std::fmt;

use crate::power::{EXIT_POWEROFF, EXIT_REBOOT, PowerAction};

/// Exit code meaning "switch to the console session".
pub const EXIT_CONSOLE: i32 = 202;
/// Exit code meaning "switch to the desktop session".
pub const EXIT_DESKTOP: i32 = 203;

/// What a session program asks init for when it exits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handoff {
    /// Power off or restart the machine.
    Power(PowerAction),
    /// Run the console shell.
    Console,
    /// Run the desktop compositor.
    Desktop,
}

impl Handoff {
    /// The exit code that requests it.
    pub const fn exit_code(self) -> i32 {
        match self {
            Self::Power(a) => a.exit_code(),
            Self::Console => EXIT_CONSOLE,
            Self::Desktop => EXIT_DESKTOP,
        }
    }

    /// The request an exit code makes, if any.
    pub const fn from_exit_code(code: i32) -> Option<Self> {
        match code {
            EXIT_POWEROFF => Some(Self::Power(PowerAction::PowerOff)),
            EXIT_REBOOT => Some(Self::Power(PowerAction::Reboot)),
            EXIT_CONSOLE => Some(Self::Console),
            EXIT_DESKTOP => Some(Self::Desktop),
            _ => None,
        }
    }
}

impl fmt::Display for Handoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Power(a) => a.fmt(f),
            Self::Console => f.write_str("console session"),
            Self::Desktop => f.write_str("desktop session"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_200_to_203() {
        let all = [
            (200, Handoff::Power(PowerAction::PowerOff)),
            (201, Handoff::Power(PowerAction::Reboot)),
            (202, Handoff::Console),
            (203, Handoff::Desktop),
        ];
        for (code, h) in all {
            assert_eq!(h.exit_code(), code);
            assert_eq!(Handoff::from_exit_code(code), Some(h));
        }
        for code in [0, 1, 2, 130, 199, 204, 255, -1] {
            assert_eq!(Handoff::from_exit_code(code), None);
        }
        assert_eq!(Handoff::Console.to_string(), "console session");
    }
}
