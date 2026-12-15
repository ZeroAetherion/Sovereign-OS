// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-shell`: connects [`Shell`] to the compositor.
//!
//! The compositor starts it once it listens at `sovereign_wire::SOCKET`.
//! Each window gets a sealed memfd [`Surface`] at its `Attach`; before
//! every commit the damaged rows of the shell's image are copied into it.
//! It starts the Terminal and Monitor programs when asked
//! ([`Shell::take_spawns`]) and reaps them; they connect to the compositor
//! themselves. It keeps `sovereign-files` (the file manager and the
//! Open/Save dialog provider) running for the whole session, restarting it
//! with a back-off, and asks it for its window over `app.fs.browse` (which
//! the file manager grants the shell alone). The shell ends when the compositor closes the connection
//! (exit 0, after giving its programs a moment to end: they see the
//! compositor go too) or refuses it (exit 1).

#![forbid(unsafe_code)]

use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use sovereign_client::Connection;
use sovereign_fs_ux::intents::BROWSE;
use sovereign_sdk::bus::{self, Bus};
use sovereign_sdk::poll::Poller;
use sovereign_shell::{App, Shell};

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-shell: {}", format_args!($($t)*)) };
}

/// How long to keep trying to connect.
const CONNECT_FOR: Duration = Duration::from_secs(5);
/// Most programs (Terminal, Monitor) running at once: the compositor takes
/// 8 clients, two of them the shell and the file manager.
const MAX_PROGRAMS: usize = 5;
/// The file manager.
const FILES: &str = "/bin/sovereign-files";
/// Most times the file manager is restarted in a session.
const FILES_RESTARTS: u32 = 5;
/// How long programs get to end once the compositor is gone.
const PROGRAMS_END_FOR: Duration = Duration::from_millis(800);

/// Programs the shell started.
#[derive(Default)]
struct Programs {
    running: Vec<(&'static str, Child)>,
    /// The resident file manager.
    files: Option<Child>,
    /// Its restarts so far, and when the next may happen.
    files_restarts: u32,
    files_next: Option<Instant>,
    /// The bus, for `app.fs.browse` (opened on first use).
    bus: Option<Bus>,
    tag: u64,
}

impl Programs {
    /// Start the file manager (with its window at once: `browse`).
    fn start_files(&mut self, browse: bool) {
        let mut cmd = Command::new(FILES);
        if browse {
            cmd.arg("--browse");
        }
        match cmd.spawn() {
            Ok(c) => {
                log!("started {FILES} (pid {})", c.id());
                self.files = Some(c);
                self.files_next = None;
            }
            Err(e) => log!("cannot start {FILES}: {e}"),
        }
    }

    /// Show the Files window: ask the running file manager, or start it
    /// with its window.
    fn browse(&mut self) {
        self.reap();
        if self.files.is_none() {
            return self.start_files(true);
        }
        if self.bus.is_none() {
            match Bus::open() {
                Ok(b) => self.bus = Some(b),
                Err(e) => return log!("{}: {e}", bus::PATH),
            }
        }
        self.tag += 1;
        let call = bus::Command::Call { tag: self.tag, name: BROWSE.into(), fields: Vec::new() };
        if let Some(Err(e)) = self.bus.as_ref().map(|b| b.send(&call)) {
            log!("{BROWSE}: {e}");
        }
    }

    /// Replies to `app.fs.browse` (only failures are worth a line).
    fn bus_replies(&mut self) {
        let Some(b) = self.bus.as_mut() else { return };
        while let Ok(Some(ev)) = b.recv() {
            if let bus::Event::Reply { result, .. } = ev
                && result < 0
            {
                log!("{BROWSE}: error {}", -result);
            }
        }
    }

    /// Restart the file manager once its back-off has passed.
    fn keep_files(&mut self) {
        if self.files.is_some() {
            return;
        }
        if let Some(at) = self.files_next
            && Instant::now() >= at
        {
            self.files_restarts += 1;
            self.start_files(false);
        }
    }

    fn start(&mut self, program: &'static str) {
        self.reap();
        if self.running.len() >= MAX_PROGRAMS {
            log!("not starting {program}: {MAX_PROGRAMS} programs running");
            return;
        }
        match Command::new(program).spawn() {
            Ok(c) => {
                log!("started {program} (pid {})", c.id());
                self.running.push((program, c));
            }
            Err(e) => log!("cannot start {program}: {e}"),
        }
    }

    /// Reap the programs that ended.
    fn reap(&mut self) {
        let ended = match self.files.as_mut().map(Child::try_wait) {
            Some(Ok(Some(st))) => Some(sovereign_sdk::process::Exit::from(st).to_string()),
            Some(Err(e)) => Some(e.to_string()),
            _ => None,
        };
        if let (Some(st), Some(c)) = (ended, self.files.as_ref()) {
            log!("{FILES} (pid {}) ended: {st}", c.id());
            self.files = None;
            if self.files_restarts < FILES_RESTARTS {
                self.files_next = Some(Instant::now() + Duration::from_secs(1 << self.files_restarts.min(4)));
            } else {
                log!("not restarting {FILES} again");
            }
        }
        self.running.retain_mut(|(program, c)| match c.try_wait() {
            Ok(Some(st)) => {
                log!("{program} (pid {}) ended: {}", c.id(), sovereign_sdk::process::Exit::from(st));
                false
            }
            Ok(None) => true,
            Err(_) => false,
        });
    }

    /// Wait a moment for every program to end (they leave when the
    /// compositor does); ones still running are left to the kernel.
    fn wait_all(&mut self) {
        let end = Instant::now() + PROGRAMS_END_FOR;
        while !(self.running.is_empty() && self.files.is_none()) && Instant::now() < end {
            self.reap();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("usage: sovereign-shell\n  the desktop shell (started by sovereign-compositor)");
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

fn run() -> Result<(), String> {
    let mut conn = Connection::connect(CONNECT_FOR)?;
    let mut programs = Programs::default();
    let result = serve(&mut conn, &mut programs);
    programs.wait_all();
    result
}

/// Send the shell's requests, with surfaces.
fn flush(conn: &mut Connection, shell: &mut Shell) -> Result<(), String> {
    let reqs = shell.take_requests();
    conn.send(reqs, |id| shell.image(id))?;
    // Surfaces of windows the user closed.
    conn.retain_windows(|id| shell.image(id).is_some());
    Ok(())
}

fn serve(conn: &mut Connection, programs: &mut Programs) -> Result<(), String> {
    let mut shell = Shell::new();
    flush(conn, &mut shell)?;
    programs.start_files(false);
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    conn.watch(&poller, 0)?;
    loop {
        // Wake up now and then to reap and restart the file manager.
        let ready = poller.wait(Some(Duration::from_secs(1))).map_err(|e| format!("epoll: {e}"))?;
        if !ready.is_empty() {
            let Some(events) = conn.recv()? else {
                log!("the compositor closed the connection");
                return Ok(());
            };
            for ev in events {
                shell.handle(ev)?;
            }
        }
        for line in shell.take_log() {
            log!("{line}");
        }
        for app in shell.take_spawns() {
            match app {
                App::Files => programs.browse(),
                _ => {
                    if let Some(program) = app.program() {
                        programs.start(program);
                    }
                }
            }
        }
        programs.reap();
        programs.keep_files();
        programs.bus_replies();
        flush(conn, &mut shell)?;
    }
}
