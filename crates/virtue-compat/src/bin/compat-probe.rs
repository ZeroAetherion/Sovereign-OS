// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `/bin/compat-probe`: the kernel conformance probe. One check per kernel
//! item Sovereign OS tracks upstream (`virtue_compat::probe::CHECKS`), each
//! run in a process of its own and reported as `ok`, `gap` (with its PUI,
//! issue and what was observed) or `fail`.
//!
//! ```text
//! compat-probe                 every check but console-keys
//! compat-probe --keys          ... and console-keys (press Up, then x)
//! compat-probe --check NAME    one check, in this process
//! compat-probe --list          the checks and the release each is filed for
//! ```
//!
//! Exit status 0 unless a check failed to run (gaps are the kernel's).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use virtue_compat::probe::{self, CHECKS, Context, NOTES, Status};

/// How long one check may take before it counts as hung.
const LIMIT: Duration = Duration::from_secs(10);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("/bin/compat-probe"));
    let cx = Context { exe };
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--check", name] => {
            println!("{}", probe::run(name, &cx).wire());
            ExitCode::SUCCESS
        }
        ["--helper", "exit"] => ExitCode::SUCCESS,
        ["--helper", "exit7"] => {
            std::thread::sleep(std::time::Duration::from_millis(200));
            ExitCode::from(7)
        }
        ["--helper", "winch"] => {
            probe::winch_helper();
            ExitCode::SUCCESS
        }
        ["--helper", "lock", path] => {
            probe::lock_helper(Path::new(path));
            ExitCode::SUCCESS
        }
        ["--list"] => {
            for c in CHECKS {
                let fix = c.fixed_in.unwrap_or("-");
                println!("{:<16} {:<13} {:<7} {}", c.name, probe::item(c), fix, c.what);
            }
            ExitCode::SUCCESS
        }
        [] => all(&cx, false),
        ["--keys"] => all(&cx, true),
        _ => {
            eprintln!("usage: compat-probe [--keys] | --check NAME | --list");
            ExitCode::from(2)
        }
    }
}

fn all(cx: &Context, keys: bool) -> ExitCode {
    let u = sovereign_sdk::sysinfo::uname();
    let kernel = format!("{} {}", u.release, u.version);
    let run: Vec<_> = CHECKS.iter().filter(|c| keys || c.name != "console-keys").collect();
    println!("compat-probe: kernel {kernel}: {} checks, each in its own process", run.len());
    let mut outcomes = Vec::new();
    for c in run {
        let o = if c.name == "console-keys" { probe::console_keys() } else { probe::run_isolated(cx, c.name, LIMIT) };
        println!("{}", probe::report_line(c, &o));
        outcomes.push(o);
    }
    for n in NOTES {
        println!("{n}");
    }
    println!("{}", probe::summary(&outcomes));
    if outcomes.iter().any(|o| o.status == Status::Fail) { ExitCode::from(1) } else { ExitCode::SUCCESS }
}
