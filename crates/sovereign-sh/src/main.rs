// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-sh`: interactive shell on Aetherion's console.
//!
//! * `sovereign-sh`: interactive (prompt, motd, the ready line).
//! * `sovereign-sh -c LINE`: run one line and exit with its status.
//! * `sovereign-sh FILE`: run a script line by line.
//!
//! Input arrives through the kernel's line discipline (canonical mode:
//! Aetherion echoes and edits the line), so a line is read whole. End of
//! file (`^D`, or no keyboard attached) leaves the shell; `dominion-init`
//! starts a new one.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use sovereign_sh::{Flow, READY, Shell, VERSION};

fn code(c: i32) -> ExitCode {
    ExitCode::from((c & 0xff) as u8)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let mut sh = Shell::from_env();
    match args.get(1).map(String::as_str) {
        Some("-c") => {
            let Some(line) = args.get(2) else {
                eprintln!("sh: -c needs a command line");
                return code(2);
            };
            return match sh.run_line(line) {
                Flow::Exit(c) => code(c),
                Flow::Continue => code(sh.status),
            };
        }
        Some("-h" | "--help") => {
            println!("usage: sovereign-sh [-c LINE | SCRIPT]");
            return ExitCode::SUCCESS;
        }
        Some(script) => return run_script(&mut sh, script),
        None => {}
    }

    sh.interactive = true;
    if let Ok(motd) = std::fs::read_to_string("/etc/motd") {
        print!("{motd}");
    }
    println!("{READY} (sovereign-sh {VERSION}; type `help` for commands)");
    let stdin = io::stdin();
    let mut buf = Vec::new();
    loop {
        print!("{}", sh.prompt());
        let _ = io::stdout().flush();
        buf.clear();
        match stdin.lock().read_until(b'\n', &mut buf) {
            Ok(0) => {
                println!();
                return ExitCode::SUCCESS;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!("sh: cannot read the console: {e}");
                return code(1);
            }
        }
        let line = String::from_utf8_lossy(&buf);
        if let Flow::Exit(c) = sh.run_line(line.trim_end_matches(['\n', '\r'])) {
            return code(c);
        }
    }
}

fn run_script(sh: &mut Shell, path: &str) -> ExitCode {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sh: {path}: {e}");
            return code(127);
        }
    };
    for line in text.lines() {
        if let Flow::Exit(c) = sh.run_line(line) {
            return code(c);
        }
    }
    code(sh.status)
}
