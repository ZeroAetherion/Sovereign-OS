// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/claude`: the front that lets `claude` be typed in any terminal. It
//! runs `virtue-compat run claude ARGS...` in its place; the vendor's
//! program itself is installed by the user (`virtue-compat install`), never
//! shipped.
//!
//! Until Aetherion serves Landlock (PUI-35, ZeroAetherion/Aetherion#32) it
//! only says how to start `claude` unconfined: `--unconfined` is the
//! person's choice each time, and this front never passes it.

#![forbid(unsafe_code)]

use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

use virtue_compat::scope;

/// The launcher.
const LAUNCHER: &str = "/bin/virtue-compat";

fn main() -> ExitCode {
    if !scope::LANDLOCK {
        eprint!("claude: {}", scope::unconfined_notice("claude"));
        return ExitCode::from(126);
    }
    let err =
        Command::new(LAUNCHER).arg0("virtue-compat").arg("run").arg("claude").args(std::env::args_os().skip(1)).exec();
    eprintln!("claude: {LAUNCHER}: {err}");
    ExitCode::from(127)
}
