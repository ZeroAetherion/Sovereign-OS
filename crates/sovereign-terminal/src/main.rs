// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-terminal`: a terminal window running [`SHELL`] on a
//! pseudo-terminal.
//!
//! 1. Connects to the compositor and opens its window (the grid sized from
//!    the screen, [`sovereign_terminal::CELLS`] where it fits).
//! 2. Starts [`SHELL`] on a new pty of that size, as the leader of its own
//!    session with the pty as its controlling terminal.
//! 3. One epoll loop: the program's output goes to the screen, keys to the
//!    pty; the window is committed once the compositor took the last frame.
//! 4. Ends when the window closes or the compositor goes (then it ends the
//!    program's whole session itself: Aetherion sends no `SIGHUP` when a pty
//!    master closes), or when the program ends (then it closes the window).
//!
//! A clicked `OSC 8` link is opened with [`XDG_OPEN`] (at most
//! [`MAX_OPENING`] at a time), the one program the shell's
//! `app.session.open_url` answers.
//!
//! It logs its lifecycle to stdout; what is typed and shown never is.

#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::Duration;

use sovereign_client::Connection;
use sovereign_sdk::caps;
use sovereign_sdk::poll::Poller;
use sovereign_sdk::pty::{self, Pty, WinSize};
use sovereign_terminal::{NAME, Terminal};

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-terminal: {}", format_args!($($t)*)) };
}

/// The program a terminal runs.
const SHELL: &str = "/bin/sovereign-sh";
/// How long the program's session gets to end after `SIGTERM`.
const GRACE: Duration = Duration::from_millis(500);
/// Most output read per wake-up (the window is redrawn in between).
const READ_PER_WAKE: usize = 64 << 10;
/// Most typed input kept while the program is not reading.
const MAX_PENDING_INPUT: usize = 64 << 10;

/// What opens a link: the compat tree's `xdg-open`, on every image
/// (`sovereign_bridge::session::OPEN_URL_CALLER`).
const XDG_OPEN: &str = "/usr/lib/virtue-compat/bin/xdg-open";
/// Most links on their way at once.
const MAX_OPENING: usize = 4;

const COMPOSITOR: u64 = 0;
const PTY: u64 = 1;

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: {NAME}\n  a terminal window running {SHELL} (started from the Apps menu)");
        return ExitCode::SUCCESS;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn flush(conn: &mut Connection, term: &mut Terminal) -> Result<(), String> {
    let reqs = term.take_requests();
    conn.send(reqs, |id| term.image(id))
}

/// Why the loop ended.
enum End {
    /// The user closed the window.
    Closed,
    /// The compositor went away.
    Disconnected,
    /// The program ended (or hung up the terminal).
    ProgramEnded,
}

fn run() -> Result<(), String> {
    let mut conn = Connection::connect(Duration::from_secs(5))?;
    let mut term = Terminal::new();
    flush(&mut conn, &mut term)?;
    // Wait for the compositor's Welcome: the grid size depends on its screen.
    let size = loop {
        let Some(events) = conn.recv()? else { return Err("the compositor closed the connection".into()) };
        for ev in events {
            term.handle(ev)?;
        }
        if let Some((cols, rows, width, height)) = term.size() {
            break WinSize { cols, rows, width, height };
        }
    };
    for line in term.take_log() {
        log!("{line}");
    }
    let env = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("SOVEREIGN_TERMINAL", "1")];
    // NT sync (`/dev/ntsync`) and the W^X opt-in (kind 15) go on to the
    // shell alone, on their way to `virtue-compat` (Wine); a link's
    // `xdg-open` holds neither.
    if let Err(e) = caps::line::close() {
        log!("warning: cannot scope NT sync and the W^X opt-in for children: {e}");
    }
    let (spawned, scoped) = caps::line::spawn(SHELL, || pty::spawn(SHELL, &[], &env, size));
    if let Err(e) = scoped {
        log!("warning: NT sync and W^X opt-in scope around {SHELL}: {e}");
    }
    let (pty, mut child) = spawned.map_err(|e| format!("{SHELL} on a pty: {e}"))?;
    log!("started {SHELL} (pid {}) on {}, {}x{}", child.id(), pty.path(), size.cols, size.rows);
    flush(&mut conn, &mut term)?;

    let end = serve(&mut conn, &mut term, &pty)?;
    match end {
        End::ProgramEnded => {
            // Whatever is left of its session goes too (a job it left behind).
            let ended = child.terminate(GRACE).map_err(|e| format!("reap: {e}"))?;
            log!("{SHELL} (pid {}) ended: {}; closing the window", child.id(), ended.exit);
            term.close();
            let _ = flush(&mut conn, &mut term);
        }
        End::Closed | End::Disconnected => {
            let why = if matches!(end, End::Closed) { "window closed" } else { "the compositor closed the connection" };
            // No SIGHUP comes from closing the master (Aetherion #7): end the
            // session before letting go of the pty.
            let ended = child.terminate(GRACE).map_err(|e| format!("end the session: {e}"))?;
            log!("{why}: ended session {} ({} signal(s); {SHELL} {})", child.id(), ended.signalled, ended.exit);
        }
    }
    drop(pty);
    Ok(())
}

fn serve(conn: &mut Connection, term: &mut Terminal, pty: &Pty) -> Result<End, String> {
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    conn.watch(&poller, COMPOSITOR)?;
    poller.add(pty, PTY).map_err(|e| format!("epoll: {e}"))?;
    let mut buf = vec![0u8; 16 << 10];
    let mut pending: Vec<u8> = Vec::new();
    let mut opening: Vec<Child> = Vec::new();
    loop {
        // Typed input the pty did not take yet: try again soon.
        let timeout = if pending.is_empty() { None } else { Some(Duration::from_millis(20)) };
        let ready = poller.wait(timeout).map_err(|e| format!("epoll: {e}"))?;
        if ready.contains(&COMPOSITOR) {
            let Some(events) = conn.recv()? else { return Ok(End::Disconnected) };
            for ev in events {
                term.handle(ev)?;
            }
            if term.closed() {
                return Ok(End::Closed);
            }
            if let Some((cols, rows, width, height)) = term.take_resize() {
                // Programs read it with TIOCGWINSZ (`stty size`); Aetherion
                // sends no SIGWINCH.
                pty.resize(WinSize { cols, rows, width, height }).map_err(|e| format!("resize the pty: {e}"))?;
            }
            // "resized to COLSxROWS cells", "copied N bytes", ...
            for line in term.take_log() {
                log!("{line}");
            }
            for url in term.take_links() {
                open_link(&mut opening, &url);
            }
        }
        reap(&mut opening);
        if ready.contains(&PTY) {
            let mut taken = 0;
            while taken < READ_PER_WAKE {
                match pty.read(&mut buf) {
                    Ok(0) => {
                        // Hung up: every descriptor of the slave closed.
                        flush(conn, term)?;
                        return Ok(End::ProgramEnded);
                    }
                    Ok(n) => {
                        term.feed(&buf[..n]);
                        taken += n;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => return Err(format!("read the pty: {e}")),
                }
            }
        }
        pending.extend(term.take_input());
        if pending.len() > MAX_PENDING_INPUT {
            pending.drain(..pending.len() - MAX_PENDING_INPUT);
        }
        while !pending.is_empty() {
            match pty.write(&pending) {
                Ok(0) => break,
                Ok(n) => {
                    pending.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                // EIO: the program ended; the read side reports it.
                Err(_) => {
                    pending.clear();
                    break;
                }
            }
        }
        flush(conn, term)?;
    }
}

/// Open `url` with [`XDG_OPEN`] (nothing of it on the pty: its output is
/// discarded and its exit status logged).
fn open_link(opening: &mut Vec<Child>, url: &str) {
    reap(opening);
    if opening.len() >= MAX_OPENING {
        log!("{MAX_OPENING} links are still opening; this one is not");
        return;
    }
    let child =
        Command::new(XDG_OPEN).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match child {
        Ok(c) => {
            log!("started {XDG_OPEN} (pid {})", c.id());
            opening.push(c);
        }
        Err(e) => log!("{XDG_OPEN}: {e}"),
    }
}

/// Reap the link openers that ended.
fn reap(opening: &mut Vec<Child>) {
    opening.retain_mut(|c| match c.try_wait() {
        Ok(None) => true,
        Ok(Some(status)) => {
            if !status.success() {
                log!("{XDG_OPEN} (pid {}) ended: {status}", c.id());
            }
            false
        }
        Err(_) => false,
    });
}
