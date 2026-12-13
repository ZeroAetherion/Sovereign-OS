//! `sovereign-shell`: connects [`Shell`] to the compositor.
//!
//! The compositor starts it once it listens at `sovereign_wire::SOCKET`.
//! Each window gets a sealed memfd [`Surface`] at its `Attach`; before
//! every commit the damaged rows of the shell's image are copied into it.
//! It starts the Terminal and Monitor programs when asked
//! ([`Shell::take_spawns`]) and reaps them; they connect to the compositor
//! themselves. The shell ends when the compositor closes the connection
//! (exit 0, after giving its programs a moment to end: they see the
//! compositor go too) or refuses it (exit 1).

#![forbid(unsafe_code)]

use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use sovereign_client::Connection;
use sovereign_shell::Shell;

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-shell: {}", format_args!($($t)*)) };
}

/// How long to keep trying to connect.
const CONNECT_FOR: Duration = Duration::from_secs(5);
/// Most programs (Terminal, Monitor) running at once: the compositor takes
/// 8 clients, one of them the shell.
const MAX_PROGRAMS: usize = 6;
/// How long programs get to end once the compositor is gone.
const PROGRAMS_END_FOR: Duration = Duration::from_millis(800);

/// Programs the shell started.
#[derive(Default)]
struct Programs {
    running: Vec<(&'static str, Child)>,
}

impl Programs {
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
        while !self.running.is_empty() && Instant::now() < end {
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
    loop {
        let Some(events) = conn.recv()? else {
            log!("the compositor closed the connection");
            return Ok(());
        };
        for ev in events {
            shell.handle(ev)?;
        }
        for line in shell.take_log() {
            log!("{line}");
        }
        for app in shell.take_spawns() {
            if let Some(program) = app.program() {
                programs.start(program);
            }
        }
        programs.reap();
        flush(conn, &mut shell)?;
    }
}
