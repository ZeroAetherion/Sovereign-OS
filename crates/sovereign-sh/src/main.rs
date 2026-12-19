// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-sh`: interactive shell on Aetherion's console.
//!
//! * `sovereign-sh`: interactive (prompt, motd, the ready line).
//! * `sovereign-sh -c LINE`: run one line and exit with its status.
//! * `sovereign-sh FILE`: run a script line by line.
//!
//! On a terminal the shell edits lines itself ([`sovereign_sh::line`]):
//! the terminal is raw while a line is typed and cooked again while the
//! line runs, so commands see the usual terminal and `^C` reaches them.
//! Anything else on stdin (a pipe) is read line by line as it comes. End of
//! file (`^D` on an empty line, or no keyboard attached) leaves the shell;
//! `dominion-init` starts a new one.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use sovereign_sdk::{console, tty};
use sovereign_sh::line::{Draw, Editor, Input};
use sovereign_sh::{Flow, READY, Shell, VERSION};

fn code(c: i32) -> ExitCode {
    ExitCode::from((c & 0xff) as u8)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    // NT sync (`/dev/ntsync`) goes on only to `virtue-compat` (and
    // `/bin/claude`, which runs it), and the W^X opt-in (kind 15) only to
    // `virtue-compat`, for Wine: no other command holds either.
    if let Err(e) = sovereign_sdk::caps::line::close() {
        eprintln!("sh: warning: cannot scope NT sync and the W^X opt-in for commands: {e}");
    }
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
    let mut editor =
        tty::stdin_is_terminal().then(|| Editor::new(Draw::for_term(std::env::var("TERM").ok().as_deref())));
    let mut buf = Vec::new();
    loop {
        if let Some(ed) = editor.as_mut() {
            match edited_line(ed, &sh.prompt(), &stdin) {
                Ok(Input::Line(line)) => {
                    ed.add_history(&line);
                    if let Flow::Exit(c) = sh.run_line(&line) {
                        return code(c);
                    }
                    continue;
                }
                Ok(Input::Interrupted) => {
                    sh.status = 130;
                    continue;
                }
                Ok(Input::Eof) => {
                    println!();
                    return ExitCode::SUCCESS;
                }
                Err(e) => {
                    // No raw mode on this terminal: read cooked lines.
                    eprintln!("sh: line editing off: {e}");
                    editor = None;
                }
            }
        }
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

/// One line typed on the terminal, edited with `ed` in raw mode; the
/// terminal's own modes are back before this returns.
fn edited_line(ed: &mut Editor, prompt: &str, stdin: &io::Stdin) -> io::Result<Input> {
    let raw = tty::Raw::enter()?;
    let width = || console::size().map_or(80, |(cols, _)| usize::from(cols));
    let read = ed.read_line(prompt, width, &mut stdin.lock(), &mut io::stdout().lock());
    raw.restore()?;
    read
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
