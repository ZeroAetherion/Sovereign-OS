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
//! the file manager grants the shell alone). It serves
//! `app.session.open_url` for `xdg-open` ([`sovereign_shell::open_url`]):
//! the address goes to a running Sovereign Browser over `app.browser.open`,
//! or the browser is started with `--open URL`. It serves
//! `app.session.run_windows` for Files ([`sovereign_shell::run_windows`]):
//! the person is asked the first time a program runs in a boot, then
//! `virtue-compat run wine --file PATH` starts on NT sync's line. The shell ends when the
//! compositor closes the connection (exit 0, after giving its programs a
//! moment to end: they see the compositor go too) or refuses it (exit 1).

#![forbid(unsafe_code)]

use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use sovereign_bridge::session::{self, BROWSER, BROWSER_OPEN, OPEN_OPTION, OPEN_URL, RUN_WINDOWS};
use sovereign_client::Connection;
use sovereign_fs_ux::intents::BROWSE;
use sovereign_sdk::bus::{self, Bus, Event};
use sovereign_sdk::caps;
use sovereign_sdk::poll::Poller;
use sovereign_shell::open_url::{Action, Caller, Opener};
use sovereign_shell::run_windows::{Program, Runner, Step};
use sovereign_shell::{App, Shell};
use virtue_compat::pe;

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
/// `virtue-compat`, which runs Windows programs (on NT sync's line).
const VIRTUE_COMPAT: &str = "/bin/virtue-compat";
/// The largest Windows program the shell hashes before asking.
const MAX_PROGRAM: u64 = 4 << 30;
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
    /// The bus: `app.fs.browse` and `app.browser.open` calls, and the
    /// `app.session.open_url` it serves.
    bus: Option<Bus>,
    tag: u64,
    /// The open-URL calls under way.
    opener: Opener,
    /// The run-Windows calls under way, and what was approved this boot.
    runner: Runner,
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
            return log!("{BROWSE}: no bus");
        }
        self.tag += 1;
        let call = bus::Command::Call { tag: self.tag, name: BROWSE.into(), fields: Vec::new() };
        if let Some(Err(e)) = self.bus.as_ref().map(|b| b.send(&call)) {
            log!("{BROWSE}: {e}");
        }
    }

    /// Open the bus and serve `app.session.open_url`; without it the
    /// session still runs (`xdg-open` then prints the address).
    fn open_bus(&mut self) {
        let b = match Bus::open() {
            Ok(b) => b,
            Err(e) => return log!("{}: {e}; not serving {OPEN_URL}", bus::PATH),
        };
        for (name, caller) in [(OPEN_URL, session::OPEN_URL_CALLER), (RUN_WINDOWS, session::RUN_WINDOWS_CALLER)] {
            let specs = session::specs(name).unwrap_or_default();
            match b.register(name, session::VERSION, true, specs) {
                Ok(()) => log!("serving {name} for {caller}"),
                // EEXIST: another process took the name first; say so loudly.
                Err(e) => log!("cannot serve {name}: {e}"),
            }
        }
        self.bus = Some(b);
    }

    /// Bus events: open-URL calls, their browser replies, and replies to
    /// `app.fs.browse` (only failures are worth a line).
    fn bus_events(&mut self, shell: &mut Shell, now_ms: u64) {
        let mut actions = Vec::new();
        let mut steps = Vec::new();
        if let Some(b) = self.bus.as_mut() {
            loop {
                match b.recv() {
                    Ok(Some(Event::Delivery { token, pid, name, fields })) if name == OPEN_URL => {
                        let caller = caller(pid);
                        actions.extend(self.opener.delivery(token, &caller, bus::str_field(&fields, 0), now_ms));
                    }
                    Ok(Some(Event::Delivery { token, pid, name, fields })) if name == RUN_WINDOWS => {
                        steps.extend(self.runner.delivery(token, &caller(pid), bus::str_field(&fields, 0)));
                    }
                    Ok(Some(Event::Delivery { token, name, .. })) => {
                        log!("call to {name}, which the shell does not serve");
                        actions.push(Action::Answer { token, result: -session::EINVAL });
                    }
                    Ok(Some(Event::Reply { tag, result, .. })) => match self.opener.reply(tag, result) {
                        Some(a) => actions.extend(a),
                        None if result < 0 => log!("{BROWSE}: error {}", -result),
                        None => {}
                    },
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        log!("bus: {e}");
                        break;
                    }
                }
            }
        }
        actions.extend(self.opener.tick(now_ms));
        self.act(actions);
        self.step(shell, steps);
    }

    /// Carry out the runner's steps (they may lead to more).
    fn step(&mut self, shell: &mut Shell, mut steps: Vec<Step>) {
        while !steps.is_empty() {
            for step in std::mem::take(&mut steps) {
                match step {
                    Step::Log(line) => log!("{line}"),
                    Step::Read { token, pid, path } => {
                        steps.extend(self.runner.program(token, pid, read_program(&path)))
                    }
                    Step::Ask(q) => {
                        // Answered at once: Files never waits on a person's click.
                        if shell.ask_run(&q) {
                            steps.extend(self.runner.asked(q.token));
                        } else {
                            steps.extend(self.runner.ask_failed(q.token));
                        }
                    }
                    Step::Start { token, path } => {
                        let ok = self.start_with(
                            VIRTUE_COMPAT,
                            &["run", "wine", "--file", &path],
                            &[("SOVEREIGN_DESKTOP", "1")],
                        );
                        steps.extend(Runner::started(token, ok));
                    }
                    Step::Answer { token, result } => {
                        if let Some(Err(e)) = self.bus.as_ref().map(|b| b.answer(token, result, Vec::new())) {
                            log!("{RUN_WINDOWS}: answer: {e}");
                        }
                    }
                }
            }
        }
    }

    /// Carry out the opener's actions (they may lead to more).
    fn act(&mut self, mut actions: Vec<Action>) {
        while !actions.is_empty() {
            for action in std::mem::take(&mut actions) {
                match action {
                    Action::Log(line) => log!("{line}"),
                    Action::Answer { token, result } => {
                        if let Some(Err(e)) = self.bus.as_ref().map(|b| b.answer(token, result, Vec::new())) {
                            log!("{OPEN_URL}: answer: {e}");
                        }
                    }
                    Action::Call { tag, url } => {
                        let call =
                            bus::Command::Call { tag, name: BROWSER_OPEN.into(), fields: session::url_fields(&url) };
                        let sent = match self.bus.as_ref() {
                            Some(b) => b.send(&call),
                            None => Err(std::io::Error::from_raw_os_error(2)),
                        };
                        if let Err(e) = sent {
                            actions.extend(self.opener.send_failed(tag, e.raw_os_error().unwrap_or(5)));
                        }
                    }
                    Action::Start { token, url } => {
                        let result =
                            if self.start_with(BROWSER, &[OPEN_OPTION, &url], &[]) { 0 } else { -session::EIO };
                        actions.push(Action::Answer { token, result });
                    }
                }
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
        self.start_with(program, &[], &[]);
    }

    /// Start `program` with `args` (never logged: an address may carry
    /// sign-in state) and `envs` added; whether it started.
    fn start_with(&mut self, program: &'static str, args: &[&str], envs: &[(&str, &str)]) -> bool {
        self.reap();
        if self.running.len() >= MAX_PROGRAMS {
            log!("not starting {program}: {MAX_PROGRAMS} programs running");
            return false;
        }
        // Only the terminal and `virtue-compat` are on the line of NT sync
        // and the W^X opt-in (`caps::line`).
        let (started, scoped) =
            caps::line::spawn(program, || Command::new(program).args(args).envs(envs.iter().copied()).spawn());
        if let Err(e) = scoped {
            log!("warning: NT sync and W^X opt-in scope around {program}: {e}");
        }
        match started {
            Ok(c) => {
                log!("started {program} (pid {})", c.id());
                self.running.push((program, c));
                true
            }
            Err(e) => {
                log!("cannot start {program}: {e}");
                false
            }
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

/// Read the Windows program at `path` for the question: its headers
/// (it must be one Wine runs here), SHA-256 and BLAKE3.
fn read_program(path: &str) -> Result<Program, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let meta = f.metadata().map_err(|e| format!("{path}: {e}"))?;
    if !meta.is_file() || meta.len() > MAX_PROGRAM {
        return Err(format!("{path}: not a file of at most 4 GiB"));
    }
    let (mut sha, mut b3, mut head) = (Sha256::new(), cherub_blake3::Hasher::new(), Vec::new());
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{path}: {e}"))?;
        if n == 0 {
            break;
        }
        if head.len() < pe::HEAD {
            let take = (pe::HEAD - head.len()).min(n);
            head.extend_from_slice(&buf[..take]);
        }
        sha.update(&buf[..n]);
        b3.update(&buf[..n]);
    }
    let kind = pe::parse(&head).map_err(|e| format!("{path}: {e}"))?.describe();
    let sha256 = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Program { path: path.to_string(), sha256, blake3: *b3.finalize().as_bytes(), kind })
}

/// The calling process as `/proc` shows it.
fn caller(pid: u32) -> Caller {
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned());
    let parent = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| {
        // `pid (comm) state ppid ...`: comm may hold spaces and parentheses.
        let ppid: u32 = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
        let comm = std::fs::read_to_string(format!("/proc/{ppid}/comm")).ok()?;
        Some((ppid, comm.trim_end().to_string()))
    });
    Caller { pid, exe, parent }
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
    // NT sync (`/dev/ntsync`) and the W^X opt-in (kind 15) go on to
    // terminals and `virtue-compat` alone, on their way to Wine: Files, the
    // Monitor and the browser hold neither.
    if let Err(e) = caps::line::close() {
        log!("warning: cannot scope NT sync and the W^X opt-in for children: {e}");
    }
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
    programs.open_bus();
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    conn.watch(&poller, 0)?;
    if let Some(b) = programs.bus.as_ref() {
        poller.add(b, 1).map_err(|e| format!("epoll: {e}"))?;
    }
    let epoch = Instant::now();
    loop {
        // Wake up now and then to reap and restart the file manager.
        let ready = poller.wait(Some(Duration::from_secs(1))).map_err(|e| format!("epoll: {e}"))?;
        if ready.contains(&0) {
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
        programs.bus_events(&mut shell, u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX));
        for (token, run) in shell.take_answers() {
            let steps = programs.runner.answered(token, run);
            programs.step(&mut shell, steps);
        }
        flush(conn, &mut shell)?;
    }
}
