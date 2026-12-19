// Copyright (c) 2026 Bobby "Zero" Spicer
// SPDX-License-Identifier: MPL-2.0
//! `sovereign-files`: the file manager and the Open/Save dialog provider.
//!
//! The shell starts it once per desktop session and keeps it running. It
//! connects to the compositor (no window until asked), serves
//! `app.fs.open` and `app.fs.save` (`PUBLIC`: any program may ask the user
//! for a path) and `app.fs.browse` (granted to its parent, the shell,
//! which calls it for the Apps menu's Files entry) on `/dev/aetherion-bus`.
//! A dialog answers with the chosen path (result 0, the path as data) or
//! `-ECANCELED`; the caller opens the path with its own rights. A Windows
//! program opened in the Files window is handed to the shell over
//! `app.session.run_windows`, which asks the person and starts it: Files
//! never starts a program itself (it is not on NT sync's line).
//!
//! It keeps the volume (READ, WRITE, EXECUTE: snapshots) and the `app`
//! namespace of the kernel's capabilities and drops the rest. Ends when the
//! compositor goes.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Duration;

use sovereign_bridge::session::{self, RUN_WINDOWS};
use sovereign_client::Connection;
use sovereign_fs_ux::demo::HOME;
use sovereign_fs_ux::files::{Files, NAME};
use sovereign_fs_ux::fs::RealFs;
use sovereign_fs_ux::intents::{self, BROWSE, OPEN, SAVE};
use sovereign_sdk::bus::{self, Bus, Event, str_field};
use sovereign_sdk::caps::{self, Kind};
use sovereign_sdk::poll::Poller;

/// `EINVAL`.
const EINVAL: i64 = 22;

macro_rules! log {
    ($($t:tt)*) => { println!("sovereign-files: {}", format_args!($($t)*)) };
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let browse = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!(
                "usage: {NAME} [--browse [PATH]]\n  the file manager and Open/Save dialogs \
                 (started by the desktop shell); --browse opens the Files window at once"
            );
            return ExitCode::SUCCESS;
        }
        Some("--browse") => Some(args.get(1).cloned()),
        Some(other) => {
            log!("error: unknown argument {other:?}");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    match run(browse) {
        Ok(why) => {
            log!("{why}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            log!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Keep the volume and the `app` namespace; drop the rest.
fn narrow() {
    if !caps::supported() {
        return;
    }
    for k in Kind::RESTRICTABLE.into_iter().filter(|k| !matches!(k, Kind::Volume | Kind::AppNamespace)) {
        match caps::restrict(k, 0) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(2) => {}
            Err(e) => log!("could not drop the {} capability: {e}", k.name()),
        }
    }
    if let Err(e) = caps::set_child_scope(None, 0) {
        log!("could not empty the child scope: {e}");
    }
}

fn flush(conn: &mut Connection, files: &mut Files<RealFs>) -> Result<(), String> {
    let reqs = files.take_requests();
    conn.send(reqs, |id| files.image(id))?;
    conn.retain_windows(|id| files.image(id).is_some());
    Ok(())
}

fn answer(bus: &Bus, files: &mut Files<RealFs>) {
    for (token, r) in files.take_answers() {
        let (result, data) = match r {
            Ok(path) => (0, path.into_bytes()),
            Err(e) => (e, Vec::new()),
        };
        if let Err(e) = bus.answer(token, result, data) {
            log!("answer: {e}");
        }
    }
}

fn deliver(bus: &Bus, files: &mut Files<RealFs>, token: u64, pid: u32, name: &str, f: &[sovereign_sdk::bus::Field]) {
    let refused = match name {
        OPEN | SAVE => {
            let save = name == SAVE;
            log!("{} dialog for pid {pid}", if save { "save" } else { "open" });
            files.dialog(token, save, str_field(f, 0).unwrap_or(""), str_field(f, 1), str_field(f, 2)).err()
        }
        BROWSE => {
            files.browse(str_field(f, 0));
            if let Err(e) = bus.answer(token, 0, Vec::new()) {
                log!("answer: {e}");
            }
            None
        }
        _ => Some(-EINVAL),
    };
    if let Some(errno) = refused
        && let Err(e) = bus.answer(token, errno, Vec::new())
    {
        log!("answer: {e}");
    }
}

/// Hand the Windows programs the person opened to the shell.
fn run_windows(bus: &Bus, files: &mut Files<RealFs>, tag: &mut u64) {
    for path in files.take_runs() {
        *tag += 1;
        let call = bus::Command::Call { tag: *tag, name: RUN_WINDOWS.into(), fields: session::path_fields(&path) };
        match bus.send(&call) {
            Ok(()) => log!("{RUN_WINDOWS}: asked the shell to run {path}"),
            Err(e) => log!("{RUN_WINDOWS}: {e}"),
        }
    }
}

/// What the shell answered.
fn ran(result: i64) -> String {
    match result {
        0 => "started".into(),
        session::RUN_WINDOWS_ASKED => "the shell asks the person first".into(),
        r if r == -session::EPERM => "refused (not Files)".into(),
        r if r == -session::EINVAL => "refused (not a Windows program)".into(),
        r => format!("failed (errno {})", -r),
    }
}

fn run(browse: Option<Option<String>>) -> Result<&'static str, String> {
    narrow();
    let mut conn = Connection::connect(Duration::from_secs(5))?;
    let mut bus = Bus::open().map_err(|e| format!("{}: {e}", sovereign_sdk::bus::PATH))?;
    for (name, public) in [(OPEN, true), (SAVE, true), (BROWSE, false)] {
        let specs = intents::specs(name).ok_or("no specs")?;
        bus.register(name, intents::VERSION, public, specs).map_err(|e| format!("register {name}: {e}"))?;
    }
    let parent = std::os::unix::process::parent_id();
    match bus.grant(parent, BROWSE) {
        Ok(()) => log!("serving {OPEN}, {SAVE}; {BROWSE} for pid {parent}"),
        Err(e) => log!("serving {OPEN}, {SAVE}; cannot grant {BROWSE} to pid {parent}: {e}"),
    }
    let mut files = Files::new(RealFs, HOME);
    if let Some(path) = browse {
        files.browse(path.as_deref());
    }
    let mut poller = Poller::new().map_err(|e| format!("epoll: {e}"))?;
    conn.watch(&poller, 0)?;
    poller.add(&bus, 1).map_err(|e| format!("epoll: {e}"))?;
    flush(&mut conn, &mut files)?;
    let mut tag = 0;
    loop {
        let ready = poller.wait(None).map_err(|e| format!("epoll: {e}"))?;
        if ready.contains(&0) {
            let Some(events) = conn.recv()? else { return Ok("the compositor closed the connection") };
            for ev in events {
                files.handle(ev)?;
            }
        }
        while let Some(ev) = bus.recv().map_err(|e| format!("bus: {e}"))? {
            match ev {
                Event::Delivery { token, pid, name, fields } => deliver(&bus, &mut files, token, pid, &name, &fields),
                Event::Reply { result, .. } => log!("{RUN_WINDOWS}: {}", ran(result)),
                _ => {}
            }
        }
        answer(&bus, &mut files);
        run_windows(&bus, &mut files, &mut tag);
        for line in files.take_log() {
            log!("{line}");
        }
        flush(&mut conn, &mut files)?;
    }
}
